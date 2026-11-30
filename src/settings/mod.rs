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
mod moving;
pub mod nav;
pub mod network;
mod pages;
pub mod power;
pub mod prefs;
mod rows;
mod run;
pub mod stats;
pub mod storage;
pub mod system;
mod view;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Network,
    Bluetooth,
    Controllers,
    Sound,
    Picture,
    Power,
    Storage,
    Activity,
    About,
}

pub const SECTIONS: [Section; 9] = [
    Section::Network,
    Section::Bluetooth,
    Section::Controllers,
    Section::Sound,
    Section::Picture,
    Section::Power,
    Section::Storage,
    Section::Activity,
    Section::About,
];

impl Section {
    pub fn name(self) -> &'static str {
        match self {
            Section::Network => "Network",
            Section::Bluetooth => "Bluetooth",
            Section::Controllers => "Controllers",
            Section::Sound => "Sound",
            Section::Picture => "Picture",
            Section::Power => "Power",
            Section::Storage => "Storage",
            Section::Activity => "Activity",
            Section::About => "About",
        }
    }

    /// Each section's Catppuccin Mocha colour, for its marks and lines.
    pub fn color(self) -> u32 {
        match self {
            Section::Network => 0x89dceb,
            Section::Bluetooth => 0x89b4fa,
            Section::Controllers => 0xcba6f7,
            Section::Sound => 0xa6e3a1,
            Section::Picture => 0xf9e2af,
            Section::Power => 0xf38ba8,
            Section::Storage => 0x94e2d5,
            Section::Activity => 0xfab387,
            Section::About => 0xb4befe,
        }
    }

    /// Its line drawing, in the list and by the title.
    pub fn icon(self) -> Icon {
        match self {
            Section::Network => Icon::Wifi,
            Section::Bluetooth => Icon::Bluetooth,
            Section::Controllers => Icon::Gamepad,
            Section::Sound => Icon::Volume,
            Section::Picture => Icon::Tv,
            Section::Power => Icon::Power,
            Section::Storage => Icon::HardDrive,
            Section::Activity => Icon::Activity,
            Section::About => Icon::Info,
        }
    }

    /// For `MOLCAJETE_PREVIEW_SETTINGS`: the section named, any case.
    pub fn named(name: &str) -> Option<Section> {
        SECTIONS.iter().copied().find(|section| section.name().eq_ignore_ascii_case(name))
    }

    fn index(self) -> usize {
        SECTIONS.iter().position(|section| *section == self).unwrap_or(0)
    }
}

/// What a row is, so focus can stay on it when the rows are read again.
#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub enum Key {
    Cable,
    WifiSwitch,
    Wifi(String),
    WifiScan,
    WifiHidden,
    WifiOff,
    BtSwitch,
    Bt(String),
    BtScan,
    BtNone,
    Pads,
    PairPad,
    Guide(usize),
    Output(String),
    Volume,
    Mute,
    UiSounds,
    Screen,
    Resolution,
    Rate,
    Scale,
    AdaptiveSync,
    Hdr,
    Battery,
    ChargeLimit,
    Performance,
    Sleep,
    Restart,
    TurnOff,
    RestartHome,
    Drive(String),
    /// One thing that uses a drive's space: its name and the drive.
    Part(String, u64),
    /// The rest of a drive's used space, by its mount.
    Other(String),
    Graphs,
    Heading(&'static str),
    Info(&'static str),
    Updates,
    /// Shown while a section's first read has not come back.
    Reading,
}

/// How a row looks and what A does on it.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A value on the right; A does nothing (or shows more).
    Info(String),
    Toggle(bool),
    /// Left and right go through the choices; A goes to the next.
    Choose { options: Vec<String>, at: usize },
    /// A opens a list to pick from (the picture's settings).
    Pick(String),
    /// 0 to 1.
    Slider(f32),
    /// One of a few; "In use" on the one that is.
    Radio(bool),
    Action,
    Wifi { bars: u8, lock: bool, tag: Option<&'static str> },
    /// A Bluetooth device: its state, and its battery when it says.
    Device { tag: &'static str, on: bool, battery: Option<u8> },
    /// A drive: words and how full it is, 0 to 1, and what fills it: each
    /// part's share of the drive and its colour (empty for one plain bar).
    Bar { value: String, used: f32, parts: Vec<(f32, u32)> },
    /// A value with a coloured dot, matching a part of the bar above.
    Swatch { value: String, color: u32 },
    /// The controllers, as cards. Takes no focus.
    Pads(Vec<controllers::Pad>),
    /// The Activity graphs. Take no focus.
    Graphs,
    /// A small heading over a group of rows. Takes no focus.
    Heading,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: Key,
    pub label: String,
    pub sub: Option<String>,
    pub kind: Kind,
    /// Something running for this row: "Connecting…".
    pub busy: Option<String>,
    /// A line drawing before the words.
    pub icon: Option<Icon>,
    /// How far it sits in under the row it belongs to: 0 for a switch or a
    /// group's own row, 1 for what it turns on or holds.
    pub depth: u8,
    /// Shown as controller glyphs in place of the words ("Select + Start").
    pub buttons: Vec<Button>,
}

impl Row {
    fn new(key: Key, label: impl Into<String>, kind: Kind) -> Row {
        Row { key, label: label.into(), sub: None, kind, busy: None, icon: None, depth: 0, buttons: Vec::new() }
    }

    fn icon(mut self, icon: Icon) -> Row {
        self.icon = Some(icon);
        self
    }

    /// One step in, under the row before it.
    fn inner(mut self) -> Row {
        self.depth = 1;
        self
    }

    fn sub(mut self, sub: impl Into<String>) -> Row {
        let sub = sub.into();
        self.sub = (!sub.is_empty()).then_some(sub);
        self
    }
}

impl nav::Place for Row {
    fn focusable(&self) -> bool {
        !matches!(self.kind, Kind::Pads(_) | Kind::Graphs | Kind::Heading)
    }

    fn height(&self) -> f32 {
        match &self.kind {
            Kind::Pads(_) => 210.,
            Kind::Graphs => 742.,
            // A heading with no words is only a line between groups.
            Kind::Heading if self.label.is_empty() => 36.,
            Kind::Heading => 64.,
            Kind::Bar { .. } => 104.,
            _ if self.sub.is_some() => 110.,
            _ => 84.,
        }
    }
}

/// The gap between rows.
pub const ROW_GAP: f32 = 6.;
/// The height of the rows' view, under the title.
pub const ROWS_ROOM: f32 = 700.;

/// What the system is like, as last read.
#[derive(Default)]
pub struct State {
    pub network: Option<Result<network::Network, String>>,
    pub bluetooth: Option<Result<bluetooth::Bluetooth, String>>,
    pub audio: Option<Result<audio::Audio, String>>,
    pub display: Option<Result<Option<display::Output>, String>>,
    pub power: Option<power::Power>,
    pub storage: Option<system::Storage>,
    pub about: Option<system::About>,
    pub pads: Option<Vec<controllers::Pad>>,
}

/// News for the page from its background threads. A few a second at most,
/// so the size of the largest does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Update {
    Network(Result<network::Network, String>),
    Bluetooth(Result<bluetooth::Bluetooth, String>),
    Audio(Result<audio::Audio, String>),
    /// The picture, and how many picture changes had finished when it was
    /// read, or `None` if one was running then (so it may be from before).
    Display(Option<u64>, Result<Option<display::Output>, String>),
    Power(power::Power),
    Storage(system::Storage),
    About(system::About),
    Pads(Vec<controllers::Pad>),
    /// A new sample for the graphs.
    Stats,
    /// A change finished: the row it was for, and how it went.
    Done(Done),
}

pub struct Done {
    key: Key,
    result: Result<String, String>,
    /// Said when it worked.
    worked: String,
    /// What to read again afterwards.
    refresh: u32,
    /// What to do if it did not work.
    failed: Failed,
    /// For a picture change, its number (see `PICTURE_DONE`): a trial
    /// starts only on its own apply finishing.
    ticket: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
enum Failed {
    Say,
    /// A join that did not work: ask for the password again.
    AskAgain { ssid: String, hidden: bool },
    /// A picture setting that could not be applied: nothing to go back to.
    EndTrial,
    /// A charge limit or performance mode that could not be written.
    Reread,
}

/// What to read again: one bit per part.
mod part {
    pub const NETWORK: u32 = 1;
    pub const BLUETOOTH: u32 = 2;
    pub const AUDIO: u32 = 4;
    pub const DISPLAY: u32 = 8;
    pub const POWER: u32 = 16;
    pub const STORAGE: u32 = 32;
    pub const ABOUT: u32 = 64;
    pub const PADS: u32 = 128;
    pub const ALL: u32 = 255;
}

/// What the home screen should do after a press on the page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// The page is going away.
    Close,
    /// A text field wants the on-screen keyboard, or is done with it.
    OpenKeyboard,
    CloseKeyboard,
    /// Start the home screen again (the session brings it straight back).
    RestartHome,
}

/// A change the page can make, asked for from a pop-up's buttons.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Close,
    WifiOff,
    Up { uuid: String, name: String },
    Down { uuid: String, name: String },
    Forget { uuid: String, name: String },
    DeviceUp(String),
    DeviceDown(String),
    BtOff,
    BtConnect { address: String, name: String },
    BtDisconnect { address: String, name: String },
    BtForget { address: String, name: String },
    Sleep,
    Restart,
    TurnOff,
    RestartHome,
    /// Pick from a list (the picture): what the list is for and the choice.
    Pick(PickFor, usize),
    KeepPicture,
    RevertPicture,
}

impl Act {
    /// Cuts a connection off, forgets something or stops the machine.
    fn risky(&self) -> bool {
        matches!(
            self,
            Act::WifiOff
                | Act::Down { .. }
                | Act::Forget { .. }
                | Act::DeviceDown(_)
                | Act::BtOff
                | Act::BtDisconnect { .. }
                | Act::BtForget { .. }
                | Act::Sleep
                | Act::Restart
                | Act::TurnOff
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PickFor {
    Resolution,
    Rate,
    Scale,
}

/// A text box over the page, typed into with the on-screen keyboard.
#[derive(Clone, Debug, PartialEq)]
pub enum TextFor {
    Password { ssid: String, hidden: bool },
    HiddenName,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TextFocus {
    Field,
    /// One of the buttons under it: Join, Show, Cancel.
    Button(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Popup {
    /// A question or a device's details, with buttons.
    Ask { title: String, body: Vec<String>, buttons: Vec<(String, Act)>, at: usize },
    /// A list to pick one from.
    List { title: String, options: Vec<String>, at: usize, current: usize, pick: PickFor },
    Text { purpose: TextFor, text: String, show: bool, focus: TextFocus, error: Option<String> },
    /// "Keep this picture?" after a picture change, going back by itself.
    /// `applied` once the new picture is up: until then there is nothing to
    /// keep and the countdown has not started.
    Trial { before: display::Setup, output: String, until: Instant, at: usize, applied: bool, ticket: Option<u64> },
}

impl Popup {
    fn text_buttons(purpose: &TextFor) -> [&'static str; 3] {
        match purpose {
            TextFor::Password { .. } => ["Join", "Show password", "Cancel"],
            TextFor::HiddenName => ["Next", "Show", "Cancel"],
        }
    }
}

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
    volume_wanted: Arc<Mutex<Option<f32>>>,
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
        let (wanted, alive) = (self.volume_wanted.clone(), self.alive.clone());
        let _ = std::thread::Builder::new().name("settings-volume".into()).spawn(move || volume_loop(wanted, alive));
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
    }

    fn close(&mut self) -> Outcome {
        if self.closing.is_none() {
            sound::play(Sound::Back);
            self.closing = Some(Instant::now());
            self.stop();
        }
        Outcome::Close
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
            Update::Pads(pads) => self.state.pads = Some(pads),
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

/// The buttons a controller has here, for the Controllers section.
const GUIDE: [(&[Button], &str); 7] = [
    (&[Button::A], "Open, choose"),
    (&[Button::B], "Back"),
    (&[Button::Y], "A show's or movie's details"),
    (&[Button::X], "Close the focused game"),
    (&[Button::Start], "Search"),
    (&[Button::Select, Button::Start], "Home, from anywhere"),
    (&[Button::Select, Button::Y], "The on-screen keyboard"),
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
        Section::Power => part::POWER,
        Section::Storage => part::STORAGE,
        Section::Activity => 0,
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
        }
        if wanted & part::NETWORK != 0 && live() {
            send(Update::Network(network::read(first && !run::dry(), &mut ssids)));
        }
        if wanted & part::AUDIO != 0 && live() {
            send(Update::Audio(audio::read()));
        }
        if wanted & part::POWER != 0 && live() {
            send(Update::Power(power::read()));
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
fn volume_loop(wanted: Arc<Mutex<Option<f32>>>, alive: Arc<AtomicBool>) {
    while alive.load(Ordering::Relaxed) {
        let next = wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        match next {
            Some(volume) => {
                let _ = audio::set_volume(volume);
            }
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

#[cfg(test)]
mod tests;
