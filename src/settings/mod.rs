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
pub mod nav;
pub mod network;
pub mod power;
pub mod prefs;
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
/// The longest Wi-Fi password (WPA allows 63).
const MAX_TEXT: usize = 63;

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
            Kind::Pads(_) => 200.,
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
    chosen: Vec<(Key, usize, Instant)>,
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

    // --- The rows ---------------------------------------------------------

    /// The rows of the section in front.
    pub fn rows(&self) -> Vec<Row> {
        self.rows_of(self.section())
    }

    pub fn rows_of(&self, section: Section) -> Vec<Row> {
        let mut rows = match section {
            Section::Network => self.network_rows(),
            Section::Bluetooth => self.bluetooth_rows(),
            Section::Controllers => self.controller_rows(),
            Section::Sound => self.sound_rows(),
            Section::Picture => self.picture_rows(),
            Section::Power => self.power_rows(),
            Section::Storage => self.storage_rows(),
            Section::Activity => vec![Row::new(Key::Graphs, "", Kind::Graphs)],
            Section::About => self.about_rows(),
        };
        for row in &mut rows {
            if let Some((_, text)) = self.busy.iter().find(|(key, _)| *key == row.key) {
                row.busy = Some(text.clone());
            }
            if let Some((_, at, _)) = self.chosen.iter().find(|(key, ..)| *key == row.key)
                && let Kind::Choose { at: shown, options } = &mut row.kind
            {
                *shown = (*at).min(options.len().saturating_sub(1));
            }
        }
        rows
    }

    fn reading(what: &str) -> Vec<Row> {
        vec![Row::new(Key::Reading, format!("Reading {what}…"), Kind::Info(String::new()))]
    }

    fn failed(error: &str) -> Vec<Row> {
        vec![Row::new(Key::Reading, "Could not read this", Kind::Info(String::new())).sub(error.to_string())]
    }

    fn network_rows(&self) -> Vec<Row> {
        let network = match &self.state.network {
            None => return Self::reading("the network"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(network)) => network,
        };
        let mut rows = Vec::new();
        if let Some(cable) = &network.ethernet {
            let value = if cable.connected() {
                match network.ethernet_details.speed.as_deref() {
                    Some(speed) => format!("Connected, {}", network::speed_words(speed)),
                    None => "Connected".into(),
                }
            } else if cable.state == "unavailable" {
                "Not plugged in".into()
            } else if cable.state.starts_with("connecting") {
                "Connecting…".into()
            } else {
                "Plugged in, not connected".into()
            };
            let sub = network.ethernet_details.address.clone().filter(|_| cable.connected()).unwrap_or_default();
            rows.push(Row::new(Key::Cable, "Cable", Kind::Info(value)).sub(sub).icon(Icon::Cable));
            // A line between the cable and Wi-Fi.
            rows.push(Row::new(Key::Heading("Wireless"), "Wireless", Kind::Heading));
        }
        if !network.wifi_hardware {
            rows.push(Row::new(Key::WifiOff, "Wi-Fi", Kind::Info("Not available".into())).icon(Icon::Wifi));
            return rows;
        }
        rows.push(Row::new(Key::WifiSwitch, "Wi-Fi", Kind::Toggle(network.wifi_on)).icon(Icon::Wifi));
        if !network.wifi_on {
            return rows;
        }
        // The networks and what to do about them sit in under the switch.
        rows.push(Row::new(Key::Heading("In range"), "Networks in range", Kind::Heading).inner());
        for wifi in &network.networks {
            let tag = if wifi.in_use {
                Some("Connected")
            } else if wifi.saved.is_some() {
                Some("Saved")
            } else {
                None
            };
            let mut row = Row::new(Key::Wifi(wifi.ssid.clone()), wifi.ssid.clone(), Kind::Wifi { bars: wifi.bars(), lock: wifi.secured(), tag })
                .inner();
            if wifi.in_use
                && let Some(address) = &network.wifi_details.address
            {
                row = row.sub(address.clone());
            }
            rows.push(row);
        }
        if network.networks.is_empty() {
            rows.push(Row::new(Key::Info("no-networks"), "No networks found", Kind::Info(String::new())).inner());
        }
        rows.push(Row::new(Key::WifiScan, "Look for networks again", Kind::Action).icon(Icon::Refresh).inner());
        rows.push(Row::new(Key::WifiHidden, "Join a hidden network", Kind::Action).sub("Type its name and password").icon(Icon::EyeOff).inner());
        rows
    }

    fn bluetooth_rows(&self) -> Vec<Row> {
        let bluetooth = match &self.state.bluetooth {
            None => return Self::reading("Bluetooth"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(bluetooth)) => bluetooth,
        };
        if !bluetooth.present {
            return vec![Row::new(Key::BtNone, "Bluetooth", Kind::Info("Not available".into())).icon(Icon::Bluetooth)];
        }
        let mut rows = vec![Row::new(Key::BtSwitch, "Bluetooth", Kind::Toggle(bluetooth.powered)).icon(Icon::Bluetooth)];
        if !bluetooth.powered {
            return rows;
        }
        let device_row = |device: &bluetooth::Device| {
            let tag = if device.connected {
                "Connected"
            } else if device.paired {
                "Paired"
            } else {
                "Pair"
            };
            Row::new(Key::Bt(device.address.clone()), device.name.clone(), Kind::Device { tag, on: device.connected, battery: device.battery })
                .sub(device.kind())
                .icon(bluetooth::icon(device.kind()))
                .inner()
        };
        let (paired, nearby): (Vec<_>, Vec<_>) = bluetooth.devices.iter().partition(|device| device.paired);
        if !paired.is_empty() {
            rows.push(Row::new(Key::Heading("Paired"), "Paired", Kind::Heading).inner());
            rows.extend(paired.into_iter().map(device_row));
        }
        if bluetooth.discovering || !nearby.is_empty() {
            rows.push(Row::new(Key::Heading("Nearby"), "Nearby", Kind::Heading).inner());
            rows.extend(nearby.into_iter().map(device_row));
        }
        let scan = if bluetooth.discovering {
            Row::new(Key::BtScan, "Looking for devices…", Kind::Action).sub("Put the device in pairing mode")
        } else {
            Row::new(Key::BtScan, "Look for devices", Kind::Action).sub("Controllers, headphones, speakers")
        };
        rows.push(scan.icon(Icon::Search).inner());
        rows
    }

    fn controller_rows(&self) -> Vec<Row> {
        let pads = self.state.pads.clone().unwrap_or_default();
        let mut rows = vec![Row::new(Key::Pads, "", Kind::Pads(pads))];
        rows.push(Row::new(Key::PairPad, "Pair a Bluetooth controller", Kind::Action).sub("Opens Bluetooth and looks for it").icon(Icon::Bluetooth));
        rows.push(Row::new(Key::Heading("Buttons"), "Buttons to know", Kind::Heading));
        for (index, (buttons, what)) in GUIDE.iter().enumerate() {
            let mut row = Row::new(Key::Guide(index), *what, Kind::Info(String::new())).inner();
            row.buttons = buttons.to_vec();
            rows.push(row);
        }
        rows
    }

    fn sound_rows(&self) -> Vec<Row> {
        let audio = match &self.state.audio {
            None => return Self::reading("the sound"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(audio)) => audio,
        };
        let mut rows = Vec::new();
        if audio.outputs.len() > 1 {
            rows.push(Row::new(Key::Heading("Output"), "Play sound through", Kind::Heading));
        }
        for output in &audio.outputs {
            let friendly = audio::friendly(&output.name);
            let sub = if friendly != output.name { output.name.clone() } else { String::new() };
            let icon = audio::icon(&friendly);
            let row = Row::new(Key::Output(output.name.clone()), friendly, Kind::Radio(output.default)).sub(sub).icon(icon);
            rows.push(if audio.outputs.len() > 1 { row.inner() } else { row });
        }
        if audio.outputs.is_empty() {
            rows.push(Row::new(Key::Info("no-output"), "No sound output", Kind::Info(String::new())).icon(Icon::VolumeOff));
        }
        // Only a line: the rows under it say what they are.
        rows.push(Row::new(Key::Heading("Level"), "", Kind::Heading));
        let volume = self.volume.filter(|(_, at)| at.elapsed() < VOLUME_SETTLE).map_or(audio.volume, |(volume, _)| volume);
        rows.push(Row::new(Key::Volume, "Volume", Kind::Slider(volume.clamp(0., 1.))).icon(Icon::Volume));
        rows.push(Row::new(Key::Mute, "Mute", Kind::Toggle(audio.muted)).icon(Icon::VolumeOff));
        rows.push(Row::new(Key::UiSounds, "Interface sounds", Kind::Toggle(sound::enabled())).sub("The soft bubbles as you move").icon(Icon::Music));
        rows
    }

    fn picture_rows(&self) -> Vec<Row> {
        let output = match &self.state.display {
            None => return Self::reading("the picture"),
            Some(Err(error)) => return Self::failed(error),
            Some(Ok(None)) => return vec![Row::new(Key::Screen, "Screen", Kind::Info("None found".into())).icon(Icon::Tv)],
            Some(Ok(Some(output))) => output,
        };
        // The screen, and its settings in under it.
        let mut rows = vec![Row::new(Key::Screen, "Screen", Kind::Info(output.label())).sub(output.name.clone()).icon(Icon::Tv)];
        if let Some(mode) = output.current() {
            rows.push(Row::new(Key::Resolution, "Resolution", Kind::Pick(display::size_words(mode.size()))).icon(Icon::Monitor).inner());
            rows.push(Row::new(Key::Rate, "Refresh rate", Kind::Pick(display::rate_words(mode.refresh))).icon(Icon::Gauge).inner());
        }
        rows.push(
            Row::new(Key::Scale, "Scale", Kind::Pick(display::scale_words(output.scale)))
                .sub("How big Steam and the browser draw things")
                .icon(Icon::Scale)
                .inner(),
        );
        if let Some(on) = output.adaptive_sync {
            rows.push(
                Row::new(Key::AdaptiveSync, "Variable refresh", Kind::Toggle(on))
                    .sub("Smoother games on a TV that supports it")
                    .icon(Icon::Activity)
                    .inner(),
            );
        }
        if let Some(hdr) = &output.hdr {
            rows.push(Row::new(Key::Hdr, "HDR", Kind::Info("Not available".into())).sub(hdr.words()).icon(Icon::Image).inner());
        }
        rows
    }

    fn power_rows(&self) -> Vec<Row> {
        let Some(power) = &self.state.power else { return Self::reading("the power") };
        let mut rows = Vec::new();
        // The charge limit sits in under the battery, when there is one to show.
        let under_battery = |row: Row| if power.battery.is_some() { row.inner() } else { row };
        if let Some(battery) = &power.battery {
            let percent = (battery.charge * 100.).round() as u32;
            let icon = Icon::battery(percent, battery.status == "Charging");
            rows.push(Row::new(Key::Battery, "Battery", Kind::Info(power::battery_words(battery, power.plugged_in))).icon(icon));
        }
        // Without permission to change them, the limit and the mode are just
        // shown. Either way the row says when the battery is not keeping to it.
        if let Some(limit) = power.charge_limit {
            let (value, problem) = power::limit_words(limit, power.battery.as_ref());
            let row = if power.charge_limit_file.is_none() {
                Row::new(Key::ChargeLimit, "Stops charging at", Kind::Info(value.clone())).sub("Set in the system's configuration")
            } else {
                let options: Vec<String> = power::CHARGE_LIMITS.iter().map(|limit| format!("{limit}%")).collect();
                let at = power::CHARGE_LIMITS.iter().position(|option| *option == limit).unwrap_or(1);
                Row::new(Key::ChargeLimit, "Stop charging at", Kind::Choose { options, at }).sub("Lower is kinder to a battery that never leaves")
            };
            // A chooser shows the chosen limit, so a limit that is not
            // working says so in the small print.
            let chooser = matches!(row.kind, Kind::Choose { .. });
            let row = match problem {
                Some(problem) if chooser && value == "Not working" => row.sub(format!("Not working. {problem}")),
                Some(problem) => row.sub(problem),
                None => row,
            };
            rows.push(under_battery(row.icon(Icon::Plug)));
        } else if power.battery.is_some() {
            rows.push(under_battery(
                Row::new(Key::ChargeLimit, "Charge limit", Kind::Info("Not available".into()))
                    .sub("The battery's driver doesn't offer one")
                    .icon(Icon::Plug),
            ));
        }
        if let Some(mode) = &power.performance
            && power.performance_modes.is_empty()
        {
            rows.push(
                Row::new(Key::Performance, "Performance", Kind::Info(power::performance_words(mode)))
                    .sub("Set in the system's configuration")
                    .icon(Icon::Gauge),
            );
        }
        if let Some(mode) = &power.performance
            && !power.performance_modes.is_empty()
        {
            let options: Vec<String> = power.performance_modes.iter().map(|mode| power::performance_words(mode)).collect();
            let at = power.performance_modes.iter().position(|option| option == mode).unwrap_or(0);
            rows.push(Row::new(Key::Performance, "Performance", Kind::Choose { options, at }).sub("Fans and speed").icon(Icon::Gauge));
        }
        if !rows.is_empty() {
            rows.push(Row::new(Key::Heading("Turn off"), "Sleep, restart and turn off", Kind::Heading));
        }
        rows.push(
            match power.can_sleep.as_str() {
                "no" | "na" => Row::new(Key::Sleep, "Sleep", Kind::Info("Off".into())).sub("Turned off in this machine's configuration"),
                _ => Row::new(Key::Sleep, "Sleep now", Kind::Action).sub("Any button wakes it"),
            }
            .icon(Icon::Moon),
        );
        rows.push(Row::new(Key::Restart, "Restart", Kind::Action).icon(Icon::Restart));
        rows.push(Row::new(Key::TurnOff, "Turn off", Kind::Action).icon(Icon::Power));
        rows.push(Row::new(Key::RestartHome, "Restart the home screen", Kind::Action).sub("Games and apps keep running").icon(Icon::House));
        rows
    }

    fn storage_rows(&self) -> Vec<Row> {
        let Some(storage) = &self.state.storage else { return Self::reading("the drives") };
        let mut rows = Vec::new();
        for (index, drive) in storage.drives.iter().enumerate() {
            let parts = match (&storage.breakdown, drive.device) {
                (Some(breakdown), Some(device)) => breakdown.on(device),
                _ => Vec::new(),
            };
            let share = |bytes: u64| if drive.size == 0 { 0. } else { (bytes as f64 / drive.size as f64) as f32 };
            let mut libraries = 0;
            let colors: Vec<u32> = parts
                .iter()
                .map(|part| {
                    let color = storage::color(part.what, libraries);
                    libraries += usize::from(part.what == storage::What::Library);
                    color
                })
                .collect();
            let counted: u64 = parts.iter().map(|part| part.bytes).sum();
            let other = drive.taken().saturating_sub(counted);
            let mut bar: Vec<(f32, u32)> = parts.iter().zip(&colors).map(|(part, color)| (share(part.bytes), *color)).collect();
            if !bar.is_empty() {
                bar.push((share(other), storage::OTHER));
            }
            let mut row = Row::new(
                Key::Drive(drive.mount.clone()),
                drive.label(),
                Kind::Bar { value: system::drive_words(drive), used: drive.used_share(), parts: bar },
            )
            .icon(Icon::HardDrive);
            // The first drive says when a count is under way.
            if index == 0 && storage.counting {
                row = row.sub(if parts.is_empty() { "Counting what uses the space…" } else { "Counting again…" });
            }
            rows.push(row);
            if parts.is_empty() {
                continue;
            }
            rows.push(Row::new(Key::Heading("Using space"), "What takes the space", Kind::Heading));
            for (part, color) in parts.iter().zip(&colors) {
                let (sub, icon) = match part.what {
                    storage::What::Library => (format!("Jellyfin library, {}", part.folders.join(", ")), Icon::Tv),
                    storage::What::Downloads => (part.folders.join(", "), Icon::Download),
                    storage::What::Steam => ("Games, their Proton folders and Steam itself".into(), Icon::Gamepad),
                    storage::What::Pictures => (String::new(), Icon::Image),
                };
                rows.push(
                    Row::new(
                        Key::Part(part.name.clone(), part.device),
                        part.name.clone(),
                        Kind::Swatch { value: stats::bytes_short(part.bytes as f64), color: *color },
                    )
                    .sub(sub)
                    .icon(icon),
                );
            }
            rows.push(
                Row::new(Key::Other(drive.mount.clone()), "System and other", Kind::Swatch { value: stats::bytes_short(other as f64), color: storage::OTHER })
                    .sub("Apps, the system, and room Linux keeps back")
                    .icon(Icon::Chip),
            );
        }
        if rows.is_empty() {
            rows.push(Row::new(Key::Info("no-drives"), "No drives found", Kind::Info(String::new())).icon(Icon::HardDrive));
        }
        rows
    }

    fn about_rows(&self) -> Vec<Row> {
        let Some(about) = &self.state.about else { return Self::reading("this machine") };
        let mut rows = vec![Row::new(Key::Info("name"), "Name", Kind::Info(about.name.clone())).icon(Icon::Tv)];
        let mut info = |key: &'static str, label: &str, icon: Icon, value: &Option<String>| {
            if let Some(value) = value {
                rows.push(Row::new(Key::Info(key), label, Kind::Info(value.clone())).icon(icon));
            }
        };
        info("model", "Model", Icon::Laptop, &about.model);
        info("system", "System", Icon::Info, &about.system);
        info("kernel", "Linux", Icon::Terminal, &about.kernel);
        info("processor", "Processor", Icon::Chip, &about.processor);
        info("graphics", "Graphics", Icon::Monitor, &about.graphics);
        info("memory", "Memory", Icon::Memory, &about.memory.map(|bytes| format!("{} GB", (bytes as f64 / 1e9).round())));
        let address = match &self.state.network {
            Some(Ok(network)) => network.ethernet_details.address.clone().or_else(|| network.wifi_details.address.clone()),
            _ => None,
        };
        info("address", "Address on the network", Icon::Globe, &address);
        rows.push(Row::new(Key::Heading("Home screen"), "Home screen", Kind::Heading));
        let version = about.version.as_deref().map(|version| version.get(..7).unwrap_or(version).to_string());
        rows.push(Row::new(Key::Info("version"), "Version", Kind::Info(version.unwrap_or_else(|| "Test build".into()))).icon(Icon::Tag));
        rows.push(
            Row::new(Key::Updates, "Updates", Kind::Info(String::new()))
                .sub(system::update_words(about.update.as_ref(), about.version.as_deref()))
                .icon(Icon::Download),
        );
        rows
    }

    // --- Moving -----------------------------------------------------------

    /// A press while the page is in front. `keyboard` says whether the
    /// on-screen keyboard is up.
    pub fn nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        if self.closing.is_some() {
            return Outcome::Stay;
        }
        self.last_input = Instant::now();
        if self.popup.is_some() {
            return self.popup_nav(nav, keyboard);
        }
        if self.in_rows { self.rows_nav(nav) } else { self.list_nav(nav) }
    }

    fn list_nav(&mut self, nav: Nav) -> Outcome {
        match nav {
            Nav::Up | Nav::Down => {
                let to = if nav == Nav::Up { self.section.checked_sub(1) } else { Some(self.section + 1).filter(|&s| s < SECTIONS.len()) };
                match to {
                    Some(to) => {
                        sound::play(Sound::Shelf);
                        self.section = to;
                        self.section_at = Instant::now();
                        self.shown.store(to, Ordering::Relaxed);
                        self.refresh.fetch_or(parts_for(SECTIONS[to]), Ordering::Relaxed);
                        self.scroll = Tween::new(0., MOVE_TIME);
                    }
                    None => sound::play(Sound::Bump),
                }
            }
            Nav::Right | Nav::Select => self.enter_rows(),
            Nav::Back => return self.close(),
            Nav::Left => sound::play(Sound::Bump),
            _ => {}
        }
        Outcome::Stay
    }

    fn enter_rows(&mut self) {
        let rows = self.rows();
        let key = self.keys[self.section].clone();
        let at = rows.iter().position(|row| nav::Place::focusable(row) && Some(&row.key) == key.as_ref()).or_else(|| nav::first(&rows));
        match at {
            Some(at) => {
                sound::play(Sound::Move);
                self.in_rows = true;
                self.row = at;
                self.keys[self.section] = Some(rows[at].key.clone());
                self.moved_at = Instant::now();
            }
            None => sound::play(Sound::Bump),
        }
    }

    fn rows_nav(&mut self, nav: Nav) -> Outcome {
        let rows = self.rows();
        let Some(row) = rows.get(self.row).cloned() else {
            self.in_rows = false;
            return Outcome::Stay;
        };
        match nav {
            Nav::Up | Nav::Down => match nav::step(&rows, self.row, nav == Nav::Down) {
                Some(to) => {
                    sound::play(Sound::Move);
                    self.row = to;
                    self.keys[self.section] = Some(rows[to].key.clone());
                    self.moved_at = Instant::now();
                }
                None => sound::play(Sound::Bump),
            },
            Nav::Left | Nav::Right => {
                let by: i32 = if nav == Nav::Left { -1 } else { 1 };
                match &row.kind {
                    Kind::Slider(value) => self.slide(&row.key, *value, by),
                    Kind::Choose { options, at } => {
                        let to = (*at as i32 + by).rem_euclid(options.len() as i32) as usize;
                        self.choose(&row.key, to);
                    }
                    _ if nav == Nav::Left => {
                        sound::play(Sound::Shelf);
                        self.in_rows = false;
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
            Nav::Back => {
                sound::play(Sound::Back);
                self.in_rows = false;
            }
            Nav::Select => return self.select(row),
            _ => {}
        }
        Outcome::Stay
    }

    fn slide(&mut self, key: &Key, value: f32, by: i32) {
        if *key != Key::Volume {
            return;
        }
        let to = ((value * 20.).round() + by as f32).clamp(0., 20.) / 20.;
        if to == value {
            sound::play(Sound::Bump);
            return;
        }
        self.volume = Some((to, Instant::now()));
        if let Some(Ok(audio)) = &mut self.state.audio {
            audio.volume = to;
        }
        *self.volume_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(to);
        // The move sound plays at the new volume: a way to hear it.
        sound::play(Sound::Move);
    }

    fn choose(&mut self, key: &Key, to: usize) {
        sound::play(Sound::Move);
        self.chosen.retain(|(chosen, ..)| chosen != key);
        self.chosen.push((key.clone(), to, Instant::now()));
        let Some(power) = self.state.power.clone() else { return };
        match key {
            Key::ChargeLimit => {
                let (Some(file), Some(limit)) = (power.charge_limit_file.clone(), power::CHARGE_LIMITS.get(to).copied()) else { return };
                self.spawn(key.clone(), String::new(), format!("Stops charging at {limit}%"), part::POWER, Failed::Reread, move || {
                    power::set_charge_limit(&file, limit)
                });
            }
            Key::Performance => {
                let Some(mode) = power.performance_modes.get(to).cloned() else { return };
                let words = power::performance_words(&mode);
                self.spawn(key.clone(), String::new(), words, part::POWER, Failed::Reread, move || power::set_performance(&mode));
            }
            _ => {}
        }
    }

    fn select(&mut self, row: Row) -> Outcome {
        if row.busy.is_some() {
            sound::play(Sound::Bump);
            return Outcome::Stay;
        }
        match (&row.key, &row.kind) {
            (_, Kind::Toggle(on)) => self.toggle(&row.key, *on),
            (_, Kind::Choose { options, at }) => self.choose(&row.key, (at + 1) % options.len().max(1)),
            (Key::Output(name), Kind::Radio(in_use)) => {
                if *in_use {
                    sound::play(Sound::Bump);
                } else if let Some(Ok(audio)) = &self.state.audio
                    && let Some(output) = audio.outputs.iter().find(|output| output.name == *name)
                {
                    let (id, words) = (output.id, format!("Sound plays through {}", audio::friendly(name)));
                    self.spawn(row.key.clone(), "Switching…".into(), words, part::AUDIO, Failed::Say, move || audio::set_default(id));
                }
            }
            (Key::Cable, _) => self.ask_cable(),
            (Key::Wifi(ssid), _) => return self.select_wifi(ssid.clone()),
            (Key::WifiScan, _) => {
                self.spawn(row.key.clone(), "Looking…".into(), String::new(), part::NETWORK, Failed::Say, || {
                    network::rescan()?;
                    std::thread::sleep(Duration::from_secs(3));
                    Ok(String::new())
                });
            }
            (Key::WifiHidden, _) => return self.ask_text(TextFor::HiddenName),
            (Key::Bt(address), _) => self.select_bluetooth(address.clone()),
            (Key::BtScan, _) => self.scan_bluetooth(),
            (Key::PairPad, _) => {
                sound::play(Sound::Select);
                self.section = Section::Bluetooth.index();
                self.section_at = Instant::now();
                self.shown.store(self.section, Ordering::Relaxed);
                self.keys[self.section] = Some(Key::BtScan);
                self.scan_bluetooth();
                self.settle_focus();
            }
            (Key::Resolution | Key::Rate | Key::Scale, _) => self.open_pick(&row.key),
            (Key::Sleep, _) => {
                let allowed = self.state.power.as_ref().is_some_and(|power| !matches!(power.can_sleep.as_str(), "no" | "na"));
                if allowed {
                    self.ask("Sleep now?", vec!["Any button on a controller wakes it.".into()], vec![("Sleep".into(), Act::Sleep)]);
                } else {
                    self.say("Sleep is turned off in this machine's settings", true);
                }
            }
            (Key::Restart, _) => self.ask("Restart?", vec!["Games and videos stop. It comes back in a minute.".into()], vec![("Restart".into(), Act::Restart)]),
            (Key::TurnOff, _) => self.ask(
                "Turn off?",
                vec!["Games and videos stop. Turn it on again with its power button.".into()],
                vec![("Turn off".into(), Act::TurnOff)],
            ),
            (Key::RestartHome, _) => return self.act(Act::RestartHome),
            _ => sound::play(Sound::Bump),
        }
        Outcome::Stay
    }

    fn toggle(&mut self, key: &Key, on: bool) {
        match key {
            Key::WifiSwitch => {
                if on && self.state.network.as_ref().is_some_and(|network| network.as_ref().is_ok_and(network::Network::only_wifi_online)) {
                    self.ask(
                        "Turn off Wi-Fi?",
                        vec!["Wi-Fi is how this console is online now. Without it, nothing can reach it over the network.".into()],
                        vec![("Turn off Wi-Fi".into(), Act::WifiOff)],
                    );
                } else {
                    let words = if on { "Wi-Fi is off" } else { "Wi-Fi is on" }.to_string();
                    self.spawn(key.clone(), String::new(), words, part::NETWORK, Failed::Say, move || network::set_wifi(!on));
                }
            }
            Key::BtSwitch => {
                let pads = self.connected_bluetooth();
                if on && pads > 0 {
                    let them = if pads == 1 { "One device is" } else { "Some devices are" };
                    self.ask(
                        "Turn off Bluetooth?",
                        vec![format!("{them} connected through Bluetooth and will disconnect.")],
                        vec![("Turn off Bluetooth".into(), Act::BtOff)],
                    );
                } else {
                    let words = if on { "Bluetooth is off" } else { "Bluetooth is on" }.to_string();
                    self.spawn(key.clone(), String::new(), words, part::BLUETOOTH, Failed::Say, move || bluetooth::set_power(!on));
                }
            }
            Key::Mute => {
                if let Some(Ok(audio)) = &mut self.state.audio {
                    audio.muted = !on;
                }
                self.spawn(key.clone(), String::new(), String::new(), part::AUDIO, Failed::Say, move || audio::set_mute(!on));
            }
            Key::UiSounds => {
                sound::set_enabled(!on);
                prefs::save_sounds(!on);
                sound::play(Sound::Select);
            }
            Key::AdaptiveSync => {
                if !self.picture_ready() {
                    return;
                }
                if let Some(Ok(Some(output))) = &self.state.display
                    && let Some(setup) = output.setup()
                {
                    let next = display::Setup { adaptive_sync: Some(!on), ..setup };
                    self.try_picture(output.name.clone(), setup, next);
                }
            }
            _ => {}
        }
    }

    fn connected_bluetooth(&self) -> usize {
        match &self.state.bluetooth {
            Some(Ok(bluetooth)) => bluetooth.devices.iter().filter(|device| device.connected).count(),
            _ => 0,
        }
    }

    fn select_wifi(&mut self, ssid: String) -> Outcome {
        let Some(Ok(network)) = &self.state.network else { return Outcome::Stay };
        let Some(wifi) = network.networks.iter().find(|wifi| wifi.ssid == ssid).cloned() else { return Outcome::Stay };
        let only = network.only_wifi_online();
        // The one in use is found by the device's connection, whatever its
        // profile is called.
        let in_use = wifi.in_use.then(|| network.wifi_device.as_ref().map(|device| device.connection.clone())).flatten();
        let profile = network
            .profile_for(&ssid)
            .or_else(|| in_use.and_then(|name| network.profiles.iter().find(|profile| profile.name == name)))
            .cloned();
        if wifi.in_use {
            let mut body = vec![format!("Connected, signal {}%", wifi.signal)];
            if let Some(address) = &network.wifi_details.address {
                body.push(format!("Address {address}"));
            }
            if only {
                body.push("Leaving it takes this console off the network.".into());
            }
            let mut buttons = Vec::new();
            if let Some(profile) = profile {
                buttons.push(("Disconnect".into(), Act::Down { uuid: profile.uuid.clone(), name: ssid.clone() }));
                buttons.push(("Forget this network".into(), Act::Forget { uuid: profile.uuid, name: ssid.clone() }));
            }
            self.ask(&ssid, body, buttons);
        } else if let Some(profile) = profile {
            self.ask(
                &ssid,
                vec![format!("Saved, signal {}%", wifi.signal)],
                vec![
                    ("Connect".into(), Act::Up { uuid: profile.uuid.clone(), name: ssid.clone() }),
                    ("Forget this network".into(), Act::Forget { uuid: profile.uuid, name: ssid.clone() }),
                ],
            );
        } else if wifi.enterprise() {
            self.say("This network needs a user name and a certificate. Set it up from a computer.", true);
        } else if wifi.secured() {
            return self.ask_text(TextFor::Password { ssid, hidden: false });
        } else {
            self.join(ssid, None, false);
        }
        Outcome::Stay
    }

    fn ask_cable(&mut self) {
        let Some(Ok(network)) = &self.state.network else { return };
        let Some(cable) = network.ethernet.clone() else { return };
        let details = &network.ethernet_details;
        let mut body = Vec::new();
        if cable.connected() {
            body.push(match &details.speed {
                Some(speed) => format!("Connected at {}", network::speed_words(speed)),
                None => "Connected".into(),
            });
            if let Some(address) = &details.address {
                body.push(format!("Address {address}"));
            }
            if let Some(gateway) = &details.gateway {
                body.push(format!("Router {gateway}"));
            }
        } else if cable.state == "unavailable" {
            body.push("No cable is plugged in.".into());
        } else {
            body.push("A cable is plugged in but not connected.".into());
        }
        if let Some(hardware) = &details.hardware {
            body.push(format!("Hardware address {hardware}"));
        }
        let mut buttons = Vec::new();
        if cable.connected() {
            if !network.wifi_device.as_ref().is_some_and(network::Device::connected) {
                body.push("Disconnecting takes this console off the network.".into());
            }
            buttons.push(("Disconnect".into(), Act::DeviceDown(cable.name.clone())));
        } else if cable.state != "unavailable" {
            buttons.push(("Connect".into(), Act::DeviceUp(cable.name.clone())));
        }
        self.ask("Cable", body, buttons);
    }

    fn select_bluetooth(&mut self, address: String) {
        let Some(Ok(bluetooth)) = &self.state.bluetooth else { return };
        let Some(device) = bluetooth.devices.iter().find(|device| device.address == address).cloned() else { return };
        let name = device.name.clone();
        if !device.paired {
            // Keep looking while it pairs: a device that stops being seen
            // cannot be paired with.
            let _ = bluetooth::scan(40);
            self.say(format!("Pairing with {name}. Keep it in pairing mode."), false);
            let worked = format!("{name} is paired and connected");
            self.spawn(Key::Bt(address.clone()), "Pairing…".into(), worked, part::BLUETOOTH | part::PADS, Failed::Say, move || {
                bluetooth::pair(&address)
            });
            return;
        }
        let mut body = vec![format!("{}, {}", device.kind(), if device.connected { "connected" } else { "not connected" })];
        if let Some(battery) = device.battery {
            body.push(format!("Battery {battery}%"));
        }
        body.push("Forgetting it means pairing it again to use it.".into());
        let toggle = if device.connected {
            ("Disconnect".to_string(), Act::BtDisconnect { address: address.clone(), name: name.clone() })
        } else {
            ("Connect".to_string(), Act::BtConnect { address: address.clone(), name: name.clone() })
        };
        self.ask(&name, body, vec![toggle, ("Forget this device".into(), Act::BtForget { address, name: name.clone() })]);
    }

    fn scan_bluetooth(&mut self) {
        match bluetooth::scan(30) {
            Ok(()) => {
                sound::play(Sound::Select);
                if let Some(Ok(bluetooth)) = &mut self.state.bluetooth {
                    bluetooth.discovering = true;
                }
                self.refresh.fetch_or(part::BLUETOOTH, Ordering::Relaxed);
            }
            Err(error) => self.say(error, true),
        }
    }

    /// Whether the picture can be changed now: not while a change is still
    /// running or before the picture has been read again after one.
    fn picture_ready(&mut self) -> bool {
        // The picture as read must be from after every change so far, from
        // this page or a page closed before it.
        let ready = PICTURE_PENDING.load(Ordering::SeqCst) == 0 && self.picture_read_after == Some(PICTURE_DONE.load(Ordering::SeqCst));
        if !ready {
            self.refresh.fetch_or(part::DISPLAY, Ordering::Relaxed);
            self.say("One moment: the picture is still changing", false);
        }
        ready
    }

    fn open_pick(&mut self, key: &Key) {
        if !self.picture_ready() {
            return;
        }
        let Some(Ok(Some(output))) = &self.state.display else { return };
        let Some(mode) = output.current() else { return };
        let (title, options, current, pick) = match key {
            Key::Resolution => {
                let sizes = output.sizes();
                let current = sizes.iter().position(|size| *size == mode.size()).unwrap_or(0);
                ("Resolution", sizes.into_iter().map(display::size_words).collect(), current, PickFor::Resolution)
            }
            Key::Rate => {
                let rates = output.rates(mode.size());
                let current = rates.iter().position(|rate| display::Mode::same_rate(rate.refresh, mode.refresh)).unwrap_or(0);
                ("Refresh rate", rates.iter().map(|rate| display::rate_words(rate.refresh)).collect(), current, PickFor::Rate)
            }
            _ => {
                let current = display::SCALES.iter().position(|scale| (scale - output.scale).abs() < 0.01).unwrap_or(0);
                ("Scale", display::SCALES.iter().map(|scale| display::scale_words(*scale)).collect::<Vec<_>>(), current, PickFor::Scale)
            }
        };
        sound::play(Sound::Select);
        self.popup = Some(Popup::List { title: title.into(), options, at: current, current, pick });
        self.popup_at = Instant::now();
    }

    fn ask(&mut self, title: &str, body: Vec<String>, mut buttons: Vec<(String, Act)>) {
        sound::play(Sound::Select);
        buttons.push(("Close".into(), Act::Close));
        // A stray A must not drop the connection or turn the machine off:
        // when the first choice is one of those, Close is chosen to start.
        let at = if buttons[0].1.risky() { buttons.len() - 1 } else { 0 };
        self.popup = Some(Popup::Ask { title: title.into(), body, buttons, at });
        self.popup_at = Instant::now();
    }

    fn ask_text(&mut self, purpose: TextFor) -> Outcome {
        sound::play(Sound::Select);
        self.popup = Some(Popup::Text { purpose, text: String::new(), show: false, focus: TextFocus::Field, error: None });
        self.popup_at = Instant::now();
        Outcome::OpenKeyboard
    }

    fn end_popup(&mut self) {
        if let Some(popup) = self.popup.take() {
            self.popup_gone = Some((popup, Instant::now()));
            self.popup_at = Instant::now();
        }
    }

    pub fn popup_gone(&mut self) -> Option<(&Popup, f32)> {
        if self.popup_gone.as_ref().is_some_and(|(_, at)| at.elapsed() >= POPUP_TIME) {
            self.popup_gone = None;
        }
        self.popup_gone.as_ref().map(|(popup, at)| (popup, motion::Curve::EASE_IN.at(at.elapsed().as_secs_f32() / POPUP_TIME.as_secs_f32())))
    }

    fn popup_nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        let Some(popup) = self.popup.as_mut() else { return Outcome::Stay };
        match popup {
            Popup::Ask { buttons, at, .. } => match nav {
                Nav::Up | Nav::Left => step_button(at, buttons.len(), false),
                Nav::Down | Nav::Right => step_button(at, buttons.len(), true),
                Nav::Select => {
                    let act = buttons[*at].1.clone();
                    self.end_popup();
                    return self.act(act);
                }
                Nav::Back => {
                    sound::play(Sound::Back);
                    self.end_popup();
                }
                _ => {}
            },
            Popup::List { options, at, current, pick, .. } => match nav {
                Nav::Up => step_button(at, options.len(), false),
                Nav::Down => step_button(at, options.len(), true),
                Nav::Select => {
                    let (choice, same, pick) = (*at, *at == *current, *pick);
                    self.end_popup();
                    if same {
                        sound::play(Sound::Back);
                    } else {
                        return self.act(Act::Pick(pick, choice));
                    }
                }
                Nav::Back | Nav::Left => {
                    sound::play(Sound::Back);
                    self.end_popup();
                }
                _ => {}
            },
            Popup::Trial { at, applied, .. } => match nav {
                Nav::Left | Nav::Up => step_button(at, 2, false),
                Nav::Right | Nav::Down => step_button(at, 2, true),
                Nav::Select if *at == 0 && !*applied => sound::play(Sound::Bump),
                Nav::Select => {
                    let act = if *at == 0 { Act::KeepPicture } else { Act::RevertPicture };
                    return self.act(act);
                }
                Nav::Back => return self.act(Act::RevertPicture),
                _ => {}
            },
            Popup::Text { focus, show, purpose, .. } => {
                let hidden_name = *purpose == TextFor::HiddenName;
                // With the keyboard up, the arrows are its own; Enter (Start
                // on the keyboard) finishes, and Escape puts it away (the
                // home screen does that).
                if keyboard {
                    return match nav {
                        Nav::Select => self.submit_text(),
                        _ => Outcome::Stay,
                    };
                }
                match (*focus, nav) {
                    (TextFocus::Field, Nav::Select) => return Outcome::OpenKeyboard,
                    (TextFocus::Field, Nav::Down) => {
                        sound::play(Sound::Move);
                        *focus = TextFocus::Button(0);
                    }
                    (TextFocus::Button(_), Nav::Up) => {
                        sound::play(Sound::Move);
                        *focus = TextFocus::Field;
                    }
                    (TextFocus::Button(index), Nav::Left | Nav::Right) => {
                        let mut at = index;
                        step_button(&mut at, 3, nav == Nav::Right);
                        // The name box has no Show button: step over it.
                        if at == 1 && hidden_name {
                            step_button(&mut at, 3, nav == Nav::Right);
                            if at == 1 {
                                at = index;
                            }
                        }
                        *focus = TextFocus::Button(at);
                    }
                    (TextFocus::Button(0), Nav::Select) => return self.submit_text(),
                    (TextFocus::Button(1), Nav::Select) => {
                        sound::play(Sound::Select);
                        *show = !*show;
                    }
                    (TextFocus::Button(_), Nav::Select) | (_, Nav::Back) => {
                        sound::play(Sound::Back);
                        self.end_popup();
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
        }
        Outcome::Stay
    }

    /// Typed text for the text box: letters, or `None` for Backspace.
    pub fn type_text(&mut self, typed: Option<&str>) {
        let Some(Popup::Text { text, error, .. }) = self.popup.as_mut() else { return };
        match typed {
            None => {
                text.pop();
            }
            Some(typed) => {
                if text.chars().count() + typed.chars().count() <= MAX_TEXT {
                    text.push_str(typed);
                }
            }
        }
        *error = None;
        self.last_input = Instant::now();
    }

    /// Empties the text box.
    pub fn clear_text(&mut self) {
        if let Some(Popup::Text { text, error, .. }) = self.popup.as_mut() {
            text.clear();
            *error = None;
        }
    }

    fn submit_text(&mut self) -> Outcome {
        let Some(Popup::Text { purpose, text, error, .. }) = self.popup.as_mut() else { return Outcome::Stay };
        match purpose.clone() {
            TextFor::HiddenName => {
                let name = text.trim().to_string();
                if name.is_empty() {
                    *error = Some("Type the network's name".into());
                    sound::play(Sound::Error);
                    return Outcome::Stay;
                }
                sound::play(Sound::Select);
                self.popup = Some(Popup::Text {
                    purpose: TextFor::Password { ssid: name, hidden: true },
                    text: String::new(),
                    show: false,
                    focus: TextFocus::Field,
                    error: None,
                });
                self.popup_at = Instant::now();
                Outcome::Stay
            }
            TextFor::Password { ssid, hidden } => {
                let password = text.clone();
                // An open hidden network has no password.
                if !(hidden && password.is_empty()) && password.chars().count() < 8 {
                    *error = Some("Wi-Fi passwords are at least 8 letters".into());
                    sound::play(Sound::Error);
                    return Outcome::Stay;
                }
                self.end_popup();
                self.join(ssid, (!password.is_empty()).then_some(password), hidden);
                Outcome::CloseKeyboard
            }
        }
    }

    fn join(&mut self, ssid: String, password: Option<String>, hidden: bool) {
        let device = match &self.state.network {
            Some(Ok(network)) => network.wifi_device.as_ref().map(|device| device.name.clone()),
            _ => None,
        };
        let failed = if password.is_some() { Failed::AskAgain { ssid: ssid.clone(), hidden } } else { Failed::Say };
        // A WPA3-only network takes SAE, not a WPA2 key.
        let sae = match &self.state.network {
            Some(Ok(network)) => network.networks.iter().find(|wifi| wifi.ssid == ssid).is_some_and(network::Wifi::wpa3_only),
            _ => false,
        };
        let key = if hidden { Key::WifiHidden } else { Key::Wifi(ssid.clone()) };
        let worked = format!("Connected to {ssid}");
        self.spawn(key, "Joining…".into(), worked, part::NETWORK, failed, move || {
            network::join(&ssid, password.as_deref(), hidden, sae, device.as_deref()).map_err(|error| network::join_error(&error))
        });
    }

    /// Carries out a pop-up's choice.
    fn act(&mut self, act: Act) -> Outcome {
        let say = Failed::Say;
        match act {
            Act::Close => sound::play(Sound::Back),
            Act::WifiOff => self.spawn(Key::WifiSwitch, String::new(), "Wi-Fi is off".into(), part::NETWORK, say, || network::set_wifi(false)),
            Act::Up { uuid, name } => {
                let worked = format!("Connected to {name}");
                self.spawn(Key::Wifi(name.clone()), "Connecting…".into(), worked, part::NETWORK, say, move || network::up(&uuid))
            }
            Act::Down { uuid, name } => {
                let worked = format!("Left {name}");
                self.spawn(Key::Wifi(name.clone()), "Leaving…".into(), worked, part::NETWORK, say, move || network::down(&uuid))
            }
            Act::Forget { uuid, name } => {
                let worked = format!("Forgot {name}");
                self.spawn(Key::Wifi(name.clone()), "Forgetting…".into(), worked, part::NETWORK, say, move || network::forget(&uuid))
            }
            Act::DeviceUp(device) => {
                self.spawn(Key::Cable, "Connecting…".into(), "Cable connected".into(), part::NETWORK, say, move || network::device_up(&device))
            }
            Act::DeviceDown(device) => self.spawn(Key::Cable, "Disconnecting…".into(), "Cable disconnected".into(), part::NETWORK, say, move || {
                network::device_down(&device)
            }),
            Act::BtOff => self.spawn(Key::BtSwitch, String::new(), "Bluetooth is off".into(), part::BLUETOOTH, say, || bluetooth::set_power(false)),
            Act::BtConnect { address, name } => {
                let worked = format!("{name} connected");
                self.spawn(Key::Bt(address.clone()), "Connecting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::connect(&address)
                })
            }
            Act::BtDisconnect { address, name } => {
                let worked = format!("{name} disconnected");
                self.spawn(Key::Bt(address.clone()), "Disconnecting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::disconnect(&address)
                })
            }
            Act::BtForget { address, name } => {
                let worked = format!("Forgot {name}");
                self.spawn(Key::Bt(address.clone()), "Forgetting…".into(), worked, part::BLUETOOTH | part::PADS, say, move || {
                    bluetooth::forget(&address)
                })
            }
            Act::Sleep => self.spawn(Key::Sleep, "Going to sleep…".into(), String::new(), 0, say, power::sleep),
            Act::Restart => self.spawn(Key::Restart, "Restarting…".into(), String::new(), 0, say, power::restart),
            Act::TurnOff => self.spawn(Key::TurnOff, "Turning off…".into(), String::new(), 0, say, power::turn_off),
            Act::RestartHome => {
                if run::dry() {
                    self.say("A test copy does not restart", false);
                } else {
                    sound::play(Sound::Select);
                    return Outcome::RestartHome;
                }
            }
            Act::Pick(pick, choice) => self.pick(pick, choice),
            Act::KeepPicture => {
                sound::play(Sound::Select);
                self.end_popup();
                self.say("Kept. It goes back to the usual picture when the session restarts", false);
            }
            Act::RevertPicture => {
                if let Some(Popup::Trial { before, output, .. }) = self.popup.clone() {
                    sound::play(Sound::Back);
                    self.end_popup();
                    self.revert_picture(output, before, "Went back");
                }
            }
        }
        Outcome::Stay
    }

    fn pick(&mut self, pick: PickFor, choice: usize) {
        let Some(Ok(Some(output))) = &self.state.display else { return };
        let Some(setup) = output.setup() else { return };
        let next = match pick {
            PickFor::Resolution => {
                let Some(size) = output.sizes().get(choice).copied() else { return };
                let Some(mode) = output.closest(size, setup.mode.refresh) else { return };
                display::Setup { mode, ..setup }
            }
            PickFor::Rate => {
                let Some(mode) = output.rates(setup.mode.size()).get(choice).copied() else { return };
                display::Setup { mode, ..setup }
            }
            PickFor::Scale => {
                let Some(scale) = display::SCALES.get(choice).copied() else { return };
                display::Setup { scale, ..setup }
            }
        };
        self.try_picture(output.name.clone(), setup, next);
    }

    /// Applies a picture setup and asks whether to keep it.
    fn try_picture(&mut self, output: String, before: display::Setup, next: display::Setup) {
        sound::play(Sound::Select);
        let apply = output.clone();
        let ticket =
            self.start_change(Key::Screen, String::new(), String::new(), part::DISPLAY, Failed::EndTrial, move || display::apply(&apply, &next));
        self.popup = Some(Popup::Trial { before, output, until: Instant::now() + TRIAL_TIME, at: 0, applied: false, ticket });
        self.popup_at = Instant::now();
    }

    fn revert_picture(&mut self, output: String, before: display::Setup, words: &str) {
        let words = words.to_string();
        self.spawn(Key::Screen, String::new(), words, part::DISPLAY, Failed::Say, move || display::apply(&output, &before));
    }

    /// Runs a change off the interface thread. The row says `busy` until it
    /// is done, then the page says `worked` (or what went wrong) and reads
    /// `refresh` again.
    fn spawn(
        &mut self,
        key: Key,
        busy: String,
        worked: String,
        refresh: u32,
        failed: Failed,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        self.start_change(key, busy, worked, refresh, failed, work);
    }

    /// `spawn`, returning a picture change's number.
    fn start_change(
        &mut self,
        key: Key,
        busy: String,
        worked: String,
        refresh: u32,
        failed: Failed,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) -> Option<u64> {
        if !busy.is_empty() {
            self.busy.retain(|(other, _)| *other != key);
            self.busy.push((key.clone(), busy));
        }
        let job_key = key.clone();
        let picture = key == Key::Screen;
        let ticket = picture.then(|| {
            PICTURE_PENDING.fetch_add(1, Ordering::SeqCst);
            PICTURE_ASKED.fetch_add(1, Ordering::SeqCst)
        });
        let send = self.send.clone();
        let job = move || {
            let result = work();
            if picture {
                PICTURE_DONE.fetch_add(1, Ordering::SeqCst);
                PICTURE_PENDING.fetch_sub(1, Ordering::SeqCst);
            }
            send(Update::Done(Done { key, result, worked, refresh, failed, ticket }));
        };
        // The picture's changes and the choices' writes go one after another
        // in the order asked: a revert must never overtake its apply, nor an
        // older choice land after a newer one. The rest run side by side.
        if ordered(&job_key) {
            in_order(Box::new(job));
        } else {
            let _ = std::thread::Builder::new().name("settings-change".into()).spawn(job);
        }
        ticket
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
