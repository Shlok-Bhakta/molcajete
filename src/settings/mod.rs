//! The Settings page: a full-screen page with the sections down the left
//! and the chosen section's rows on the right, like a TV's own settings.
//!
//! - Network: the cable, the Wi-Fi switch and the networks in range. A on a
//!   network joins it (asking for a password on the on-screen keyboard),
//!   or for one in use or saved, offers to leave or forget it.
//! - Bluetooth: the switch, paired devices (connect, disconnect, forget) and
//!   "Look for devices", which lists what is nearby to pair with.
//! - Controllers: what is plugged in or paired, and the buttons to know.
//! - Sound: the output, the volume, mute and the interface sounds.
//! - Picture: resolution, refresh rate, scale and variable refresh, each
//!   tried first and kept only if A is pressed in time.
//! - TV: the TV itself over the network (tv.rs): pairing, turning it off,
//!   its own volume, and whether a controller turns it on and sleep off.
//! - Power: the battery and its charge limit, the performance mode, sleep,
//!   restart and turn off.
//! - Storage, Activity (live graphs of the machine's load) and About.
//!
//! The page reads the system on background threads, only while it is open,
//! and every change runs off the interface thread too; news comes back as
//! `Update`s through the home screen's event channel.

pub mod audio;
pub mod bluetooth;
pub mod controllers;
pub mod display;
mod graph;
pub mod mic;
mod moving;
pub mod nav;
pub mod network;
mod pages;
pub mod phone;
pub mod players;
pub mod power;
pub mod prefs;
mod rows;
mod run;
pub mod stats;
pub mod storage;
pub mod system;
mod types;
mod view;

pub use types::*;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    icons::{Button, Icon},
    input::Nav,
    motion::{self, Tween},
    sound::{self, Sound},
    spot::{self, Spot},
};

/// How long the page takes to come in and to go (the shared lengths in
/// motion.rs).
pub const OPEN_TIME: Duration = motion::ENTER;
pub const CLOSE_TIME: Duration = motion::LEAVE;
/// Pop-ups come and go faster.
pub const POPUP_TIME: Duration = Duration::from_millis(160);
/// Moves between rows and sections.
pub const MOVE_TIME: Duration = motion::QUICK;
/// A note at the bottom stays this long.
const NOTE_TIME: Duration = Duration::from_secs(4);
/// A picture change goes back by itself unless kept within this long.
const TRIAL_TIME: Duration = Duration::from_secs(15);
/// The page dims after this long with no input, to rest the panel.
pub const DIM_AFTER: Duration = Duration::from_secs(180);
/// Picture changes queued or running, and finished so far, for every page:
/// a page opened while an older page's revert is queued must wait for it.
static PICTURE_PENDING: AtomicU32 = AtomicU32::new(0);
static PICTURE_DONE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Numbers each picture change as it is asked for.
static PICTURE_ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Numbers each page, so news for a closed one is told apart.
static PAGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A volume read sooner than this after a change here may be from before it.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);
/// The longest Wi-Fi password: WPA takes 8 to 63 letters, or the key itself
/// as 64 hex digits.
const MAX_TEXT: usize = 64;

pub struct Settings {
    section: usize,
    /// In the rows (true) or the list of sections.
    in_rows: bool,
    row: usize,
    /// The focused row in each section, kept while the page is open.
    keys: Vec<Option<Key>>,
    state: State,
    popup: Option<Popup>,
    /// The pop-up going away, for its fade.
    popup_gone: Option<(Popup, Instant)>,
    popup_at: Instant,
    note: Option<(String, bool, Instant)>,
    /// Rows with a change running, and what they say meanwhile.
    busy: Vec<(Key, String)>,
    opened: Instant,
    closing: Option<Instant>,
    moved_at: Instant,
    section_at: Instant,
    last_input: Instant,
    scroll: Tween,
    list_scroll: Tween,
    /// The volume as last set here, and when: reads that come back before
    /// it has settled are older than it.
    volume: Option<(f32, Instant)>,
    /// The same for the TV's own volume.
    tv_volume: Option<(u8, Instant)>,
    /// The volume to set next, and the output it was read from.
    volume_wanted: Arc<Mutex<Option<audio::OutputLevel>>>,
    /// Choices set here and not read back yet (charge limit, performance).
    /// By the words of the choice, since the choices can change under it.
    chosen: Vec<(Key, String, Instant)>,
    send: Arc<dyn Fn(Update) + Send + Sync>,
    alive: Arc<AtomicBool>,
    /// What the readers should read again soon, as `part` bits.
    refresh: Arc<AtomicU32>,
    /// Which section is in front, so the readers read what is seen.
    shown: Arc<AtomicUsize>,
    stats: Arc<Mutex<stats::History>>,
    /// For screenshots: the row to focus once the section has been read.
    preview_row: Option<usize>,
    /// How many picture changes had finished when the picture shown was
    /// read, if none was running then (see `picture_ready`).
    picture_read_after: Option<u64>,
    /// Which page this is: news for a page that was closed is dropped.
    pub id: u64,
    /// The press being handled is a held direction repeating (set by the
    /// home screen): a choice stops at its end instead of going round.
    pub repeating: bool,
    /// What restarting the home screen would put an end to: asked about
    /// first, if anything.
    pub ends_with_home: Vec<String>,
}

impl Settings {
    /// The page, not reading anything yet (`start` does).
    pub fn new(send: impl Fn(Update) + Send + Sync + 'static) -> Settings {
        Settings {
            section: 0,
            in_rows: false,
            row: 0,
            keys: vec![None; SECTIONS.len()],
            state: State::default(),
            popup: None,
            popup_gone: None,
            popup_at: Instant::now(),
            note: None,
            busy: Vec::new(),
            opened: Instant::now(),
            closing: None,
            moved_at: Instant::now() - MOVE_TIME,
            section_at: Instant::now() - MOVE_TIME,
            last_input: Instant::now(),
            scroll: Tween::new(0., MOVE_TIME),
            list_scroll: Tween::new(0., MOVE_TIME),
            volume: None,
            tv_volume: None,
            volume_wanted: Arc::new(Mutex::new(None)),
            chosen: Vec::new(),
            send: Arc::new(send),
            alive: Arc::new(AtomicBool::new(true)),
            refresh: Arc::new(AtomicU32::new(part::ALL)),
            shown: Arc::new(AtomicUsize::new(0)),
            stats: Arc::new(Mutex::new(stats::History::default())),
            preview_row: None,
            picture_read_after: None,
            id: PAGES.fetch_add(1, Ordering::Relaxed),
            repeating: false,
            ends_with_home: Vec::new(),
        }
    }

    /// Opens the page and starts reading the system.
    /// A number for the next page, to tag its news with (see `id`).
    pub fn next_id() -> u64 {
        PAGES.fetch_add(1, Ordering::Relaxed)
    }

    /// Opens page number `id` and starts reading the system.
    pub fn open(id: u64, send: impl Fn(Update) + Send + Sync + 'static) -> Settings {
        let mut page = Settings::new(send);
        page.id = id;
        page.start();
        page
    }

    fn start(&self) {
        let send = self.send.clone();
        stats::start(self.alive.clone(), self.stats.clone(), move || send(Update::Stats));
        let (send, alive, refresh, shown) = (self.send.clone(), self.alive.clone(), self.refresh.clone(), self.shown.clone());
        let _ = std::thread::Builder::new().name("settings-read".into()).spawn(move || read_loop(send, alive, refresh, shown));
        let (wanted, alive, refresh) = (self.volume_wanted.clone(), self.alive.clone(), self.refresh.clone());
        let _ = std::thread::Builder::new().name("settings-volume".into()).spawn(move || volume_loop(wanted, alive, refresh));
    }

    /// Opens straight at a section, for screenshots: "network", or
    /// "network:2" with the third row focused, or "network:password" with
    /// the password box up for the first secured network.
    pub fn preview(&mut self, what: &str) {
        let (name, rest) = what.split_once(':').unwrap_or((what, ""));
        if let Some(section) = Section::named(name) {
            self.section = section.index();
            self.shown.store(self.section, Ordering::Relaxed);
            self.list_scroll = Tween::new(self.section as f32, MOVE_TIME);
        }
        if let Ok(row) = rest.parse::<usize>() {
            self.in_rows = true;
            self.row = row;
            self.preview_row = Some(row);
        }
        if rest == "password" {
            self.popup = Some(Popup::Text {
                purpose: TextFor::Password { ssid: "Upstairs".into(), hidden: false },
                text: "hunter2".into(),
                show: false,
                focus: TextFocus::Field,
                error: None,
            });
            self.popup_at = Instant::now();
        }
    }

    pub fn section(&self) -> Section {
        SECTIONS[self.section]
    }

    /// Gone once its fade has finished.
    pub fn is_gone(&self) -> bool {
        self.closing.is_some_and(|at| at.elapsed() >= CLOSE_TIME)
    }

    /// Whether a text box is up, so typed letters belong to it.
    pub fn typing(&self) -> bool {
        matches!(self.popup, Some(Popup::Text { .. }))
    }

    /// Whether a picture is being tried: its question stays until it is
    /// answered or runs out.
    pub fn trying_picture(&self) -> bool {
        matches!(self.popup, Some(Popup::Trial { .. }))
    }

    /// Whether the page should repaint often (about 15 times a second,
    /// from the home screen's timer): the graphs scroll, and a picture
    /// trial counts down.
    pub fn moving(&self) -> bool {
        self.section() == Section::Activity || matches!(self.popup, Some(Popup::Trial { .. })) || self.animating()
    }

    /// Whether something is coming in, going or sliding: drawn every frame.
    pub fn animating(&self) -> bool {
        self.opened.elapsed() < OPEN_TIME
            || self.closing.is_some()
            || self.popup_at.elapsed() < POPUP_TIME
            || self.moved_at.elapsed() < MOVE_TIME
            || self.section_at.elapsed() < MOVE_TIME
            || self.note.as_ref().is_some_and(|(_, _, at)| at.elapsed() < Duration::from_millis(250) || at.elapsed() > NOTE_TIME - Duration::from_millis(250))
    }

    /// Stops the background reading. Called when the page goes away.
    pub fn stop(&self) {
        self.alive.store(false, Ordering::Relaxed);
        bluetooth::stop_scan();
        crate::tv::want_volume(false);
    }

    fn close(&mut self) -> Outcome {
        if self.closing.is_none() {
            sound::play(Sound::Back);
            self.leave();
        }
        Outcome::Close
    }

    /// Fades away, from wherever on it, with no sound of its own.
    pub fn leave(&mut self) {
        if self.closing.is_none() {
            self.closing = Some(Instant::now());
            self.stop();
        }
    }

    /// Something every so often: a picture trial that ran out goes back.
    /// Returns true when the page needs drawing again.
    pub fn tick(&mut self) -> bool {
        if let Some(Popup::Trial { before, output, until, applied: true, .. }) = &self.popup
            && Instant::now() >= *until
        {
            let (before, output) = (*before, output.clone());
            self.end_popup();
            self.revert_picture(output, before, "Went back to the picture before");
            return true;
        }
        if self.note.as_ref().is_some_and(|(_, _, at)| at.elapsed() >= NOTE_TIME) {
            self.note = None;
            return true;
        }
        false
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        if error {
            sound::play(Sound::Error);
        }
        self.note = Some((text.into(), error, Instant::now()));
    }

    // --- News from the background --------------------------------------

    pub fn update(&mut self, update: Update) {
        match update {
            Update::Network(network) => self.state.network = Some(network),
            Update::Bluetooth(bluetooth) => self.state.bluetooth = Some(bluetooth),
            Update::Audio(audio) => {
                // A read from before the last change here would undo the slider.
                // Not when the sound went elsewhere (a headset dropped): the
                // level set here was the other output's, and the new one's
                // own shows, and is the one the next press steps from.
                let was_of = match &self.state.audio {
                    Some(Ok(old)) => old.volume_of,
                    _ => None,
                };
                if audio.as_ref().is_ok_and(|audio| audio.volume_of != was_of) {
                    self.volume = None;
                }
                let settling = self.volume.is_some_and(|(_, at)| at.elapsed() < VOLUME_SETTLE);
                let mut audio = audio;
                if settling
                    && let (Ok(audio), Some((volume, _))) = (&mut audio, self.volume)
                {
                    audio.volume = volume;
                }
                self.state.audio = Some(audio);
            }
            Update::Display(after, display) => {
                self.state.display = Some(display);
                self.picture_read_after = after;
            }
            Update::Power(power) => {
                // A read that may have started before the last choice was written.
                self.chosen.retain(|(_, _, at)| at.elapsed() < Duration::from_millis(1500));
                self.state.power = Some(power);
            }
            Update::Storage(storage) => self.state.storage = Some(storage),
            Update::About(about) => self.state.about = Some(about),
            Update::Updater(status) => {
                if let Some(about) = self.state.about.as_mut() {
                    about.update = status;
                }
            }
            Update::Pads(pads) => self.state.pads = Some(pads),
            Update::Tv(mut tv) => {
                // A read from before the last change here would undo the slider.
                if let (Some((level, at)), Some((shown, _))) = (self.tv_volume, tv.volume.as_mut())
                    && at.elapsed() < VOLUME_SETTLE
                {
                    *shown = level;
                }
                self.state.tv = Some(tv);
            }
            Update::Stats => {}
            Update::Done(done) => self.done(done),
        }
        self.settle_focus();
    }

    fn done(&mut self, done: Done) {
        self.busy.retain(|(key, _)| *key != done.key);
        // The trial starts once the new picture is up.
        if done.key == Key::Screen
            && done.result.is_ok()
            && let Some(Popup::Trial { until, applied: applied @ false, ticket, .. }) = &mut self.popup
            && *ticket == done.ticket
        {
            *applied = true;
            *until = Instant::now() + TRIAL_TIME;
        }
        self.refresh.fetch_or(done.refresh, Ordering::Relaxed);
        match done.result {
            Ok(_) => {
                if !done.worked.is_empty() {
                    sound::play(Sound::Select);
                    self.say(done.worked, false);
                }
            }
            Err(error) => match done.failed {
                // Only over nothing: a picture being tried must keep its
                // countdown, and a box the user did not just ask for would
                // come out of nowhere.
                Failed::AskAgain { .. } if self.popup.is_some() => self.say(network::join_error(&error), true),
                Failed::AskAgain { ssid, hidden } => {
                    sound::play(Sound::Error);
                    self.popup = Some(Popup::Text {
                        purpose: TextFor::Password { ssid, hidden },
                        text: String::new(),
                        show: false,
                        focus: TextFocus::Field,
                        error: Some(network::join_error(&error)),
                    });
                    self.popup_at = Instant::now();
                }
                Failed::EndTrial => {
                    if matches!(self.popup, Some(Popup::Trial { .. })) {
                        self.end_popup();
                    }
                    self.say(format!("The picture did not change: {error}"), true);
                }
                Failed::Reread => {
                    self.chosen.retain(|(key, ..)| *key != done.key);
                    self.say(error, true);
                }
                Failed::Say => self.say(error, true),
            },
        }
    }

    /// Keeps focus on the same row after the rows changed.
    fn settle_focus(&mut self) {
        if !self.in_rows {
            return;
        }
        let rows = self.rows();
        if let Some(row) = self.preview_row
            && rows.first().is_none_or(|first| first.key != Key::Reading)
        {
            self.preview_row = None;
            self.row = row;
            self.keys[self.section] = None;
        }
        let key = self.keys[self.section].clone();
        match nav::settle(&rows, self.row, |row| Some(&row.key) == key.as_ref()) {
            Some(index) => {
                self.row = index;
                self.keys[self.section] = Some(rows[index].key.clone());
            }
            // Nothing to focus any more (Bluetooth turned off elsewhere).
            None => self.in_rows = false,
        }
    }

    /// The graphs' samples, for drawing.
    pub fn history(&self) -> stats::History {
        self.stats.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Changes that must happen in the order they were asked for.
fn ordered(key: &Key) -> bool {
    matches!(key, Key::Screen | Key::ChargeLimit | Key::Performance)
}

/// Runs jobs one at a time, in the order sent, on one thread.
fn in_order(job: Box<dyn FnOnce() + Send>) {
    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: std::sync::OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, receive) = std::sync::mpsc::channel::<Job>();
        let _ = std::thread::Builder::new().name("settings-in-order".into()).spawn(move || {
            for job in receive {
                job();
            }
        });
        Mutex::new(send)
    });
    let _ = queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).send(job);
}

fn step_button(at: &mut usize, count: usize, forward: bool) {
    let to = if forward { (*at + 1).min(count.saturating_sub(1)) } else { at.saturating_sub(1) };
    sound::play(if to == *at { Sound::Bump } else { Sound::Move });
    *at = to;
}

/// The buttons a controller has here, for the Controllers section: the ones
/// nobody would guess first.
const GUIDE: [(&[Button], &str); 11] = [
    (&[Button::Select, Button::Start], "Home, from anywhere"),
    (&[Button::Select, Button::Home], "Quick settings, over a game too"),
    (&[Button::Select, Button::UpDown], "The volume, anywhere"),
    (&[Button::Select, Button::Y], "The on-screen keyboard"),
    (&[Button::Select, Button::B], "The controller as a mouse"),
    (&[Button::X], "Close what is open, or more to do with a tile"),
    (&[Button::Y], "A show's or movie's details"),
    (&[Button::LB, Button::RB], "Sections, seasons, five tiles, or a minute of a video"),
    (&[Button::Start], "Search"),
    (&[Button::A], "Open, choose"),
    (&[Button::B], "Back"),
];

/// What a section shows, as `part` bits, so it is read again when it comes
/// to the front.
fn parts_for(section: Section) -> u32 {
    match section {
        Section::Network => part::NETWORK,
        Section::Bluetooth => part::BLUETOOTH,
        Section::Controllers => part::PADS | part::BLUETOOTH,
        Section::Sound => part::AUDIO,
        Section::Picture => part::DISPLAY,
        Section::Tv => part::TV,
        Section::Power => part::POWER,
        Section::Storage => part::STORAGE,
        Section::Videos | Section::Activity => 0,
        Section::About => part::ABOUT | part::NETWORK,
    }
}

/// Reads the system while the page is open: everything at first, then what
/// is on screen every few seconds, and whatever a change asked for.
fn read_loop(send: Arc<dyn Fn(Update) + Send + Sync>, alive: Arc<AtomicBool>, refresh: Arc<AtomicU32>, shown: Arc<AtomicUsize>) {
    let mut first = true;
    let mut last_round = Instant::now();
    // Checked before each read: a page closed halfway through starts no more.
    let live = || alive.load(Ordering::Relaxed);
    // Each Wi-Fi profile's network name, read once while this page is open.
    let mut ssids = std::collections::HashMap::new();
    let mut counts = storage::rounds();
    let mut tv_seen = None;
    let mut phones_seen = crate::phones::changes();
    while alive.load(Ordering::Relaxed) {
        let mut wanted = refresh.swap(0, Ordering::Relaxed);
        // A count of what uses the drives finished: show it.
        if storage::rounds() != counts {
            counts = storage::rounds();
            wanted |= part::STORAGE;
        }
        // Every few seconds, the section in front; the network and
        // Bluetooth more often while something is happening there.
        let section = SECTIONS[shown.load(Ordering::Relaxed).min(SECTIONS.len() - 1)];
        let every = if section == Section::Bluetooth && bluetooth::scanning() { Duration::from_secs(2) } else { Duration::from_secs(4) };
        if last_round.elapsed() >= every {
            last_round = Instant::now();
            wanted |= parts_for(section) & !(part::STORAGE | part::ABOUT);
            // An update downloading or installed while About is open shows.
            if section == Section::About && live() {
                send(Update::Updater(crate::update::read_status()));
            }
        }
        if wanted & part::NETWORK != 0 && live() {
            send(Update::Network(network::read(&mut ssids)));
            // The Wi-Fi looks around again, which takes seconds: what it knew
            // shows meanwhile, and nothing else waits for it.
            if first && !run::dry() {
                let refresh = refresh.clone();
                std::thread::spawn(move || {
                    network::look_again();
                    refresh.fetch_or(part::NETWORK, Ordering::Relaxed);
                });
            }
        }
        if wanted & part::AUDIO != 0 && live() {
            send(Update::Audio(audio::read()));
        }
        if wanted & part::POWER != 0 && live() {
            send(Update::Power(power::read()));
        }
        // The TV thread's news is in memory: looked at every round while
        // its section is up, and sent on when it changed.
        let tv_shown = section == Section::Tv && live();
        crate::tv::want_volume(tv_shown);
        if (wanted & part::TV != 0 || tv_shown) && live() && (wanted & part::TV != 0 || tv_seen != Some(crate::tv::changes())) {
            tv_seen = Some(crate::tv::changes());
            send(Update::Tv(crate::tv::status()));
        }
        // A phone that came or went shows at once.
        if section == Section::Controllers && phones_seen != crate::phones::changes() {
            phones_seen = crate::phones::changes();
            wanted |= part::PADS;
        }
        if wanted & part::PADS != 0 && live() {
            send(Update::Pads(controllers::read()));
        }
        if wanted & part::DISPLAY != 0 && live() {
            let after = (PICTURE_PENDING.load(Ordering::SeqCst) == 0).then(|| PICTURE_DONE.load(Ordering::SeqCst));
            send(Update::Display(after, display::read()));
        }
        if wanted & part::ABOUT != 0 && live() {
            send(Update::About(system::read_about()));
        }
        if wanted & part::BLUETOOTH != 0 && live() {
            send(Update::Bluetooth(bluetooth::read()));
        }
        if wanted & part::STORAGE != 0 && live() {
            send(Update::Storage(system::read_storage()));
        }
        first = false;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Sets the volume to the latest wanted, so holding a direction sends one
/// change at a time instead of a pile of them.
fn volume_loop(wanted: Arc<Mutex<Option<audio::OutputLevel>>>, alive: Arc<AtomicBool>, refresh: Arc<AtomicU32>) {
    while alive.load(Ordering::Relaxed) {
        let next = wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        match next {
            Some((of, volume)) => {
                // Not set (the sound went elsewhere, or the output went away): what is there now is read.
                if audio::set_volume(of, volume).is_err() {
                    refresh.fetch_or(part::AUDIO, Ordering::Relaxed);
                }
            }
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

#[cfg(test)]
mod tests;
