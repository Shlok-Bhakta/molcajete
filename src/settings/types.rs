//! What the Settings page is made of: its sections, the keys and kinds of
//! its rows, the news from its background threads, what a press leads to,
//! and its pop-ups.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Section {
    Network,
    Bluetooth,
    Controllers,
    Sound,
    Picture,
    Videos,
    Tv,
    Power,
    Storage,
    Activity,
    About,
}

pub const SECTIONS: [Section; 11] = [
    Section::Network,
    Section::Bluetooth,
    Section::Controllers,
    Section::Sound,
    Section::Picture,
    Section::Videos,
    Section::Tv,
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
            Section::Videos => "Videos",
            Section::Tv => "TV",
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
            Section::Videos => 0x74c7ec,
            Section::Tv => 0xf5c2e7,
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
            Section::Picture => Icon::Monitor,
            Section::Videos => Icon::Play,
            Section::Tv => Icon::Tv,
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

    pub(super) fn index(self) -> usize {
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
    Phones,
    Guide(usize),
    Output(String),
    Volume,
    Mute,
    UiSounds,
    SkipOpenings,
    NextEpisode,
    EvenVolume,
    SubtitleSize,
    RestScreen,
    FullDay,
    Messages,
    Screen,
    Resolution,
    Rate,
    Scale,
    AdaptiveSync,
    Hdr,
    Battery,
    ChargeLimit,
    Performance,
    LeftAlone,
    Sleep,
    Restart,
    TurnOff,
    RestartHome,
    /// The TV: what it is and whether it is on, and its rows.
    TvState,
    TvPair,
    TvVolume,
    TvMute,
    TvWake,
    TvWithSleep,
    TvOff,
    TvForget,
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
    pub(super) fn new(key: Key, label: impl Into<String>, kind: Kind) -> Row {
        Row { key, label: label.into(), sub: None, kind, busy: None, icon: None, depth: 0, buttons: Vec::new() }
    }

    pub(super) fn icon(mut self, icon: Icon) -> Row {
        self.icon = Some(icon);
        self
    }

    /// One step in, under the row before it.
    pub(super) fn inner(mut self) -> Row {
        self.depth = 1;
        self
    }

    pub(super) fn sub(mut self, sub: impl Into<String>) -> Row {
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
    pub tv: Option<crate::tv::Status>,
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
    /// The updater's status alone, read again while About is shown: the
    /// rest of About is slow to read and read once.
    Updater(Option<crate::update::Status>),
    Pads(Vec<controllers::Pad>),
    /// What the TV thread knows (tv.rs).
    Tv(crate::tv::Status),
    /// A new sample for the graphs.
    Stats,
    /// A change finished: the row it was for, and how it went.
    Done(Done),
}

pub struct Done {
    pub(super) key: Key,
    pub(super) result: Result<String, String>,
    /// Said when it worked.
    pub(super) worked: String,
    /// What to read again afterwards.
    pub(super) refresh: u32,
    /// What to do if it did not work.
    pub(super) failed: Failed,
    /// For a picture change, its number (see `PICTURE_DONE`): a trial
    /// starts only on its own apply finishing.
    pub(super) ticket: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Failed {
    Say,
    /// A join that did not work: ask for the password again.
    AskAgain { ssid: String, hidden: bool },
    /// A picture setting that could not be applied: nothing to go back to.
    EndTrial,
    /// A charge limit or performance mode that could not be written.
    Reread,
}

/// What to read again: one bit per part.
pub(super) mod part {
    pub const NETWORK: u32 = 1;
    pub const BLUETOOTH: u32 = 2;
    pub const AUDIO: u32 = 4;
    pub const DISPLAY: u32 = 8;
    pub const POWER: u32 = 16;
    pub const STORAGE: u32 = 32;
    pub const ABOUT: u32 = 64;
    pub const PADS: u32 = 128;
    pub const TV: u32 = 256;
    pub const ALL: u32 = 511;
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
    TvForget,
    ForgetPhones,
}

impl Act {
    /// Cuts a connection off, forgets something or stops the machine.
    pub(super) fn risky(&self) -> bool {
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
                | Act::TvForget
                | Act::ForgetPhones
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
    /// The code that makes a phone a controller: its link, or why there is
    /// none.
    Phones { link: Result<String, &'static str>, at: usize },
}

impl Popup {
    pub(super) fn text_buttons(purpose: &TextFor) -> [&'static str; 3] {
        match purpose {
            TextFor::Password { .. } => ["Join", "Show password", "Cancel"],
            TextFor::HiddenName => ["Next", "Show", "Cancel"],
        }
    }
}
