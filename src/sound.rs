//! Interface sounds for the home screen.
//!
//! The interface sounds are made here when the sound thread starts: soft
//! "bubbles", each a sine that slides up into its note the way a water drop
//! does, with a gentle start, a quick fade and a small room around it. They
//! use the notes of D major pentatonic, so any two of them agree. Nothing
//! in them is sharp: no noise, no hard start, and almost nothing above
//! 3 kHz. Moves and key presses have a few slightly
//! different tunings that take turns, so scrolling bubbles instead of
//! ticking the same tick.
//!
//! One audio thread owns the output stream; `play` just sends it the sound.
//! `MOLCAJETE_MUTE` turns them off.

use std::{
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use rodio::{OutputStream, OutputStreamBuilder, buffer::SamplesBuffer};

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
    /// A move that went nowhere: the end of a row.
    Bump,
}

const ALL: [Sound; 10] = [
    Sound::Move,
    Sound::Shelf,
    Sound::Select,
    Sound::Back,
    Sound::Open,
    Sound::Close,
    Sound::Key,
    Sound::Notice,
    Sound::Error,
    Sound::Bump,
];

static PLAYER: OnceLock<Option<Sender<(Sound, Instant)>>> = OnceLock::new();

/// The least time between two plays of a sound that can come from a held
/// button: repeats arrive every 70 ms, and a sound each time machine-guns.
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

/// Off when the owner turned the interface sounds off in Settings.
static QUIET: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    QUIET.store(!on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    !QUIET.load(Ordering::Relaxed)
}

pub fn play(sound: Sound) {
    if QUIET.load(Ordering::Relaxed) {
        return;
    }
    let now = Instant::now();
    if due(&mut LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), sound, now) {
        send(sound);
    }
}

fn send(sound: Sound) {
    // Unit tests run on the TV's own machine.
    if cfg!(test) {
        return;
    }
    let player = PLAYER.get_or_init(|| {
        if std::env::var_os("MOLCAJETE_MUTE").is_some() {
            return None;
        }
        let (send, receive) = channel::<(Sound, Instant)>();
        std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || {
                let watch = Watch::default();
                let mut output = Output::open(watch.known());
                watch.opened(&output);
                let mut tried = Instant::now();
                // Whether the stream was let go for want of sounds.
                let mut resting = false;
                // When the stream last finished opening again: sounds sent
                // before that waited behind it.
                let mut reopened: Option<Instant> = None;
                // Each sound's tunings, and which one plays next.
                let mut sounds: Vec<(Sound, Vec<Vec<f32>>, usize)> = ALL
                    .iter()
                    .map(|&sound| (sound, (0..tunings(sound).len()).map(|tuning| render(sound, tuning)).collect(), 0))
                    .collect();
                loop {
                    let (sound, sent) = match receive.recv_timeout(LET_GO) {
                        Ok(next) => next,
                        // Nobody has pressed anything for a while: silence is
                        // work too, for PipeWire and the TV's sound output.
                        Err(RecvTimeoutError::Timeout) => {
                            if output.take().is_some() {
                                resting = true;
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    // A PipeWire that has restarted since the stream was
                    // opened (or was not up yet) plays nothing through it,
                    // and says nothing about it: a new stream is opened.
                    let stale = match &output {
                        // The PipeWire process the stream opened on gone is
                        // known at once, before this sound, rather than after
                        // it from the next look (the first sound after a
                        // restart was lost).
                        Some(output) => output.process.is_some_and(|process| !process.alive()) || watch.restarted_since(output.server),
                        // Opening can take a second or two: not on every sound.
                        None => resting || tried.elapsed() >= CHECK_EVERY,
                    };
                    if stale {
                        resting = false;
                        // The old one goes first.
                        drop(output.take());
                        output = Output::open(watch.known());
                        watch.opened(&output);
                        reopened = Some(Instant::now());
                        tried = Instant::now();
                    }
                    // One that waited behind a new stream opening is no
                    // longer feedback for anything.
                    let waited = reopened.is_some_and(|at| sent <= at) && sent.elapsed() >= TOO_LATE;
                    if !waited
                        && let Some(output) = &output
                        && let Some((_, takes, next)) = sounds.iter_mut().find(|(name, ..)| *name == sound)
                    {
                        let samples = takes[*next].clone();
                        *next = (*next + 1) % takes.len();
                        output.stream.mixer().add(SamplesBuffer::new(1, RATE, samples));
                    }
                    watch.look();
                }
            })
            .ok()?;
        Some(send)
    });
    if let Some(player) = player {
        let _ = player.send((sound, Instant::now()));
    }
}

/// The output stream is closed after this long without a sound, and opened
/// again by the next one.
const LET_GO: Duration = Duration::from_secs(5 * 60);

/// A sound that could not start for this long is left out.
const TOO_LATE: Duration = Duration::from_millis(300);

/// The output stream, and which PipeWire it was opened on (its cookie, when
/// it could be told).
struct Output {
    stream: OutputStream,
    server: Option<u32>,
    /// The PipeWire process running when it was opened.
    process: Option<Process>,
}

/// A process told apart from any later one given the same number: its
/// start time, from `/proc/<pid>/stat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Process {
    pid: u32,
    started: u64,
}

impl Process {
    fn of(pid: u32) -> Option<Process> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The name, in brackets, can hold spaces: count fields after it.
        let started = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        Some(Process { pid, started })
    }

    /// Whether it is still running: one small read, cheap enough for every sound.
    fn alive(&self) -> bool {
        Process::of(self.pid) == Some(*self)
    }

    /// This user's PipeWire server.
    fn pipewire() -> Option<Process> {
        let uid = unsafe { libc::getuid() };
        std::fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
            let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
            let mine = std::os::unix::fs::MetadataExt::uid(&entry.metadata().ok()?) == uid;
            (mine && std::fs::read_to_string(entry.path().join("comm")).ok()?.trim() == "pipewire").then_some(())?;
            Process::of(pid)
        })
    }
}

/// How often the PipeWire behind the stream is asked after.
const CHECK_EVERY: Duration = Duration::from_secs(5);

impl Output {
    /// Opens the stream. Which PipeWire it is on is asked now, or taken as
    /// the one last seen (`known`) when asking fails.
    fn open(known: Option<u32>) -> Option<Output> {
        let server = pipewire_cookie().or(known);
        let process = Process::pipewire();
        match OutputStreamBuilder::open_default_stream() {
            Ok(mut stream) => {
                stream.log_on_drop(false);
                Some(Output { stream, server, process })
            }
            Err(error) => {
                eprintln!("molcajete: no sound: {error}");
                None
            }
        }
    }
}

/// The running PipeWire's cookie as last looked at, asked on a thread of its
/// own (at most every `CHECK_EVERY`, after a sound) so the sounds never wait
/// for `pw-cli`.
#[derive(Default)]
struct Watch {
    /// The cookie plus one; 0 while not known.
    latest: Arc<AtomicU64>,
    looking: Arc<AtomicBool>,
    looked: std::cell::Cell<Option<Instant>>,
}

impl Watch {
    fn look(&self) {
        if self.looked.get().is_some_and(|at| at.elapsed() < CHECK_EVERY) || self.looking.swap(true, Ordering::Relaxed) {
            return;
        }
        self.looked.set(Some(Instant::now()));
        let (latest, looking) = (self.latest.clone(), self.looking.clone());
        let spawned = std::thread::Builder::new().name("pipewire-look".into()).spawn(move || {
            // Not answering counts as no news: asking can fail for a moment.
            if let Some(cookie) = pipewire_cookie() {
                latest.store(u64::from(cookie) + 1, Ordering::Relaxed);
            }
            looking.store(false, Ordering::Relaxed);
        });
        if spawned.is_err() {
            self.looking.store(false, Ordering::Relaxed);
        }
    }

    /// A stream was opened: what it saw is the latest word on PipeWire.
    fn opened(&self, output: &Option<Output>) {
        if let Some(server) = output.as_ref().and_then(|output| output.server) {
            self.latest.store(u64::from(server) + 1, Ordering::Relaxed);
        }
    }

    fn known(&self) -> Option<u32> {
        self.latest.load(Ordering::Relaxed).checked_sub(1).map(|cookie| cookie as u32)
    }

    /// Whether the PipeWire running now is not the one a stream opened on
    /// (`server`). One opened without knowing is opened again once it can
    /// be known, so that later restarts are noticed. Without `pw-cli` this
    /// cannot be told.
    fn restarted_since(&self, server: Option<u32>) -> bool {
        let latest = self.latest.load(Ordering::Relaxed);
        let restarted = latest != 0 && server.is_none_or(|server| u64::from(server) + 1 != latest);
        if restarted {
            eprintln!("molcajete: PipeWire restarted; opening the sound again");
        }
        restarted
    }
}

/// The running PipeWire's cookie, which is new each time it starts.
fn pipewire_cookie() -> Option<u32> {
    let out = crate::tools::output_within(std::process::Command::new("pw-cli").args(["info", "0"]), Duration::from_secs(2))?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).lines().find_map(|line| line.trim().strip_prefix("cookie:")?.trim().parse().ok())
}

/// Interface sounds are made at this rate; the mixer converts if the
/// output runs at another.
const RATE: u32 = 48_000;

// D major pentatonic.
const D4: f32 = 293.66;
const FS4: f32 = 369.99;
const B4: f32 = 493.88;
const D5: f32 = 587.33;
const E5: f32 = 659.26;
const FS5: f32 = 739.99;
const A5: f32 = 880.0;
const D6: f32 = 1174.66;

/// One soft note inside a sound.
#[derive(Clone, Copy)]
struct Bubble {
    /// Seconds after the sound starts.
    at: f32,
    /// The note it settles on, in Hz.
    pitch: f32,
    /// It starts at this share of `pitch` and slides there: below 1 rises
    /// like a bubble, above 1 falls.
    from: f32,
    /// Seconds for most of the slide.
    slide: f32,
    /// Seconds to fall to about a third of its loudest.
    decay: f32,
    level: f32,
}

const fn bubble(at: f32, pitch: f32, decay: f32, level: f32) -> Bubble {
    Bubble { at, pitch, from: 0.75, slide: 0.014, decay, level }
}

/// What each sound is made of: its notes, how much room it gets, and how
/// loud its loudest 50 ms should be, in dBFS.
fn recipe(sound: Sound) -> (Vec<Bubble>, f32, f32) {
    match sound {
        // A single small drop.
        Sound::Move => (vec![bubble(0.0, A5, 0.034, 1.0)], 0.10, -27.0),
        Sound::Key => (vec![Bubble { slide: 0.01, ..bubble(0.0, D6, 0.022, 1.0) }], 0.06, -30.0),
        // A lower, rounder drop.
        Sound::Shelf => (vec![bubble(0.0, D5, 0.05, 1.0)], 0.12, -25.0),
        // A soft low nudge that does not rise: nothing happened.
        Sound::Bump => (vec![Bubble { from: 1.06, slide: 0.02, ..bubble(0.0, D4, 0.04, 1.0) }], 0.08, -32.0),
        // Two drops going up.
        Sound::Select => (vec![bubble(0.0, A5, 0.05, 0.75), bubble(0.055, D6, 0.11, 1.0)], 0.22, -21.0),
        // Two drops going down.
        Sound::Back => (vec![bubble(0.0, A5, 0.045, 0.8), bubble(0.055, E5, 0.09, 1.0)], 0.18, -23.0),
        Sound::Open => (
            vec![bubble(0.0, D5, 0.045, 0.7), bubble(0.04, FS5, 0.045, 0.85), bubble(0.08, A5, 0.1, 1.0)],
            0.22,
            -22.0,
        ),
        Sound::Close => (
            vec![bubble(0.0, A5, 0.045, 0.7), bubble(0.04, FS5, 0.045, 0.85), bubble(0.08, D5, 0.1, 1.0)],
            0.22,
            -23.0,
        ),
        // A slow little rising chime.
        Sound::Notice => (
            vec![bubble(0.0, FS5, 0.14, 0.8), bubble(0.09, A5, 0.14, 0.85), bubble(0.18, D6, 0.3, 1.0)],
            0.3,
            -20.0,
        ),
        // Two low notes going down, without a rise: a soft "uh-oh".
        Sound::Error => (
            vec![
                Bubble { from: 1.0, ..bubble(0.0, B4, 0.07, 0.9) },
                Bubble { from: 1.0, ..bubble(0.12, FS4, 0.12, 1.0) },
            ],
            0.15,
            -22.0,
        ),
    }
}

/// Small detunings, in cents, that take turns for the sounds a held button
/// repeats: real drops are never quite the same.
fn tunings(sound: Sound) -> &'static [f32] {
    match sound {
        Sound::Move | Sound::Key | Sound::Shelf => &[0.0, 35.0, -25.0, 15.0],
        _ => &[0.0],
    }
}

/// How long the start of each note takes to reach full strength. Anything
/// much shorter starts with a click.
const ATTACK: f32 = 0.006;

/// Renders one tuning of a sound, mono at `RATE`.
fn render(sound: Sound, tuning: usize) -> Vec<f32> {
    let (bubbles, wet, loudness) = recipe(sound);
    let detune = 2f32.powf(tunings(sound)[tuning] / 1200.0);
    let rate = RATE as f32;
    // Each note runs until it is far below hearing (seven decays is -60 dB),
    // and the room needs a little longer to die away.
    let length = bubbles.iter().map(|b| b.at + ATTACK + 7.0 * b.decay).fold(0.0, f32::max) + 0.45;
    let mut dry = vec![0f32; (length * rate) as usize];
    for b in &bubbles {
        let start = (b.at * rate) as usize;
        let mut phase = 0f32;
        let count = ((ATTACK + 7.0 * b.decay) * rate) as usize;
        for (i, out) in dry[start..].iter_mut().take(count).enumerate() {
            let t = i as f32 / rate;
            let pitch = b.pitch * detune * (1.0 - (1.0 - b.from) * (-t / b.slide).exp());
            phase = (phase + std::f32::consts::TAU * pitch / rate) % std::f32::consts::TAU;
            // A raised-cosine start, then an even fade.
            let rise = if t < ATTACK { 0.5 - 0.5 * (std::f32::consts::PI * t / ATTACK).cos() } else { 1.0 };
            let envelope = rise * (-t / b.decay).exp();
            // The octave above, faint and gone sooner, gives the drop a
            // little body without any edge.
            let tone = phase.sin() + 0.12 * (2.0 * phase).sin() * (-t / (0.5 * b.decay)).exp();
            *out += tone * envelope * b.level;
        }
    }
    let mut samples = room(&dry, wet);
    // Bring it to its loudness, never letting the peak above -12 dBFS.
    let gain = (10f32.powf(loudness / 20.0) / loudest_rms(&samples, RATE)).min(0.25 / peak(&samples));
    samples.iter_mut().for_each(|sample| *sample *= gain);
    // Drop the silent end, then fade the last 20 ms so it ends at zero.
    let end = samples.iter().rposition(|sample| sample.abs() > 1e-4).map_or(0, |at| at + 1);
    samples.truncate(end);
    let fade = (RATE as usize / 50).min(samples.len());
    let length = samples.len();
    for (i, sample) in samples[length - fade..].iter_mut().enumerate() {
        *sample *= 1.0 - (i + 1) as f32 / fade as f32;
    }
    samples
}

/// A small, soft room: four damped echoes 30 to 44 ms apart, smeared by two
/// all-pass filters (Schroeder's design). Each echo loses some of its highs,
/// so the tail is darker than the note. `wet` is how much of it is mixed in.
fn room(dry: &[f32], wet: f32) -> Vec<f32> {
    const ECHOES: [usize; 4] = [1426, 1781, 1973, 2098];
    const SMEARS: [usize; 2] = [240, 82];
    let mut tail = vec![0f32; dry.len()];
    for delay in ECHOES {
        let (mut line, mut at, mut low) = (vec![0f32; delay], 0, 0f32);
        for (out, &x) in tail.iter_mut().zip(dry) {
            let echo = line[at];
            low += (echo - low) * 0.4;
            line[at] = x + low * 0.6;
            at = (at + 1) % delay;
            *out += echo / ECHOES.len() as f32;
        }
    }
    for delay in SMEARS {
        let (mut line, mut at) = (vec![0f32; delay], 0);
        for sample in &mut tail {
            let held = line[at];
            line[at] = *sample + held * 0.6;
            *sample = held - *sample * 0.6;
            at = (at + 1) % delay;
        }
    }
    dry.iter().zip(tail).map(|(dry, tail)| dry + tail * wet).collect()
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


#[cfg(test)]
mod tests {
    //! Renders every sound to measure it.
    //! Set MOLCAJETE_SOUND_OUT to a directory to also get WAV files.

    use super::*;

    #[test]
    fn a_server_that_went_away_is_noticed_before_the_next_sound() {
        // A process that has ended, as PipeWire does when it restarts.
        let mut child = std::process::Command::new("sleep").arg("0.05").spawn().unwrap();
        let process = Process::of(child.id()).unwrap();
        assert!(process.alive());
        child.wait().unwrap();
        assert!(!process.alive());
        // Our own process, whose name has no surprises, reads back the same.
        let me = Process::of(std::process::id()).unwrap();
        assert!(me.alive());
        assert_eq!(Process::of(std::process::id()), Some(me));
    }

    fn db(value: f32) -> f32 {
        20.0 * value.max(1e-9).log10()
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

    /// Energy above about 3 kHz, as a share of all of it. Sharp sounds
    /// (clicks, glass, noise) put a lot up there; soft ones almost none.
    /// Two Butterworth high-pass stages in a row (RBJ's biquad), so the
    /// notes themselves, an octave or more below, barely count.
    fn bright_share(samples: &[f32]) -> f32 {
        let w = std::f32::consts::TAU * 3000.0 / RATE as f32;
        let alpha = w.sin() / std::f32::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        let b = [(1.0 + w.cos()) / 2.0 / a0, -(1.0 + w.cos()) / a0, (1.0 + w.cos()) / 2.0 / a0];
        let a = [-2.0 * w.cos() / a0, (1.0 - alpha) / a0];
        let mut high = samples.to_vec();
        for _ in 0..2 {
            let (mut x1, mut x2, mut y1, mut y2) = (0f32, 0f32, 0f32, 0f32);
            for sample in &mut high {
                let x = *sample;
                let y = b[0] * x + b[1] * x1 + b[2] * x2 - a[0] * y1 - a[1] * y2;
                (x2, x1, y2, y1) = (x1, x, y1, y);
                *sample = y;
            }
        }
        (rms(&high) / rms(samples)).powi(2)
    }

    #[test]
    fn interface_sounds_are_soft_quiet_and_clean() {
        for sound in ALL {
            for tuning in 0..tunings(sound).len() {
                let samples = render(sound, tuning);
                let (first, last) = (samples[0].abs(), samples[samples.len() - 1].abs());
                // Largest jump between two samples against the peak: a
                // click shows as a jump near the peak itself.
                let jump = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs()).fold(0., f32::max);
                if tuning == 0 {
                    println!(
                        "{sound:?}: {} ms, peak {:.1} dBFS, loudest 50 ms {:.1} dBFS, above 3 kHz {:.2}%, largest step {:.1} dB under peak",
                        samples.len() * 1000 / RATE as usize,
                        db(peak(&samples)),
                        db(loudest_rms(&samples, RATE)),
                        100.0 * bright_share(&samples),
                        db(peak(&samples)) - db(jump),
                    );
                    write_wav(&format!("{sound:?}").to_lowercase(), RATE, &samples);
                }
                assert!(db(peak(&samples)) <= -12.0, "{sound:?} peaks too high");
                assert!(first < 1e-3 && last < 1e-3, "{sound:?} would click");
                assert!(bright_share(&samples) < 0.02, "{sound:?} is sharp");
                assert!(jump < 0.25 * peak(&samples), "{sound:?} jumps");
            }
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
}
