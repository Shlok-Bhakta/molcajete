//! Quick settings: a panel down the right side that the controller's home
//! button opens over whatever the home screen shows, like a TV's own quick
//! menu. The things worth changing from the couch without going into
//! Settings: the volume, mute, where the sound goes (a Bluetooth headset,
//! say), a paired phone's sound mixed in and its calls, the mic (its level,
//! which one, and a test that plays back what it heard), the headset's mic,
//! the sleep timer, turning the TV off (once it is paired, tv.rs) and
//! sleeping now. Settings itself is one row away.
//!
//! Select + the home button opens it over anything else: a game, a video, an
//! app (over.rs). It then has rows for what is under it too: the keyboard,
//! the mouse, the way home, and closing it.
//!
//! More rows than fit scroll, keeping the focused one in view.
//!
//! True black with a thin line around it; focus is a short coloured mark
//! and brighter words, as on the Settings page.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures::channel::mpsc::UnboundedSender;
use gpui::{AnyElement, Context, Div, Window, div, hsla, linear_color_stop, linear_gradient, prelude::*, px, rgb};

use super::{talking::Show, Event, Home, Item, LAVENDER, MOVE_TIME, OVERLAY, RED, SUBTEXT, TEXT, corner, sleep};
use crate::{
    icons::{self, Button},
    input::Nav,
    motion::{self, Presence, ease},
    settings::{audio, mic, phone, power},
    sound::{self, Sound},
    spot::{self, Spot},
};

/// A second A on "Sleep now" within this long puts the machine to sleep.
pub(super) const CONFIRM_TIME: Duration = Duration::from_secs(4);
/// A volume read sooner than this after a change here may be from before it.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);
/// What logind says about sleeping, as the panel learns it.
pub(super) const SLEEP_ASKING: u8 = 0;
const SLEEP_ON: u8 = 1;
pub(super) const SLEEP_OFF: u8 = 2;
const SLEEP_UNKNOWN: u8 = 3;
/// How often the sound is read again while the panel is up.
const AUDIO_EVERY: Duration = Duration::from_secs(3);
/// One press of left or right on the volume.
const VOLUME_STEP: f32 = 0.05;
pub(super) const WIDTH: f32 = 680.;
/// The longest a stopping video can hold off sleep.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// How tall the rows may be together: what is left of the panel under its
/// heading and over its last line. More scroll.
const ROWS_HEIGHT: f32 = 684.;
const ROW_GAP: f32 = 10.;
/// How tall the fade is where rows are scrolled out.
const FADE: f32 = 56.;
/// The panel, or a page, untouched for this long has been left open, not
/// left in use.
const LEFT_OPEN: Duration = Duration::from_secs(10 * 60);

/// Whether the panel, or a page of the home screen's, should hold back an
/// update's restart: only while someone may still be using it. It keeps
/// little a restart would lose, so one left open on an idle TV does not hold;
/// left open for days, the panel once kept every update from the TV for as
/// long.
pub(super) fn holds_restart(open: bool, idle: Duration) -> bool {
    open && idle < LEFT_OPEN
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Volume,
    Mute,
    Output,
    /// A paired phone: its sound in the mix, or its call.
    Phone,
    /// The mic's level and mute.
    Mic,
    /// Which mic is used.
    MicFrom,
    /// Records a few seconds and plays them back.
    MicTest,
    HeadsetMic,
    /// How much of a Discord call is shown over games (talking.rs).
    Talking,
    /// The size the game under it draws in (sharp.rs).
    Sharp,
    /// YouTube's video in the corner, over everything (small.rs).
    Small,
    /// The home screen's own there (small_video.rs).
    SmallVideo,
    Timer,
    /// Over a game or an app: Select + Y, for those who don't know it...
    Keyboard,
    /// ...Select + B...
    Mouse,
    /// ...and Select + Start.
    GoHome,
    /// Closes what the panel was opened over.
    CloseApp,
    Settings,
    TurnOffTv,
    SleepNow,
}

impl Row {
    /// For `MOLCAJETE_PREVIEW_QUICK`.
    fn named(name: &str) -> Option<Row> {
        Some(match name {
            "volume" => Row::Volume,
            "mute" => Row::Mute,
            "output" => Row::Output,
            "phone" => Row::Phone,
            "mic" => Row::Mic,
            "micfrom" => Row::MicFrom,
            "mictest" => Row::MicTest,
            "headsetmic" => Row::HeadsetMic,
            "talking" => Row::Talking,
            "youtube" => Row::Small,
            "video" => Row::SmallVideo,
            "sleep" | "timer" => Row::Timer,
            "settings" => Row::Settings,
            "tv" => Row::TurnOffTv,
            "sleepnow" => Row::SleepNow,
            _ => return None,
        })
    }
}

/// A level for the phone's sound: its streams, and the level. The same for
/// the mic: its nodes (`mic::Mics::nodes`).
type PhoneLevel = (Vec<u32>, f32);

pub(super) struct Quick {
    row: Row,
    shown: Presence,
    moved_at: Instant,
    /// The sound, once read; None until then.
    audio: Option<audio::Audio>,
    /// Set when PipeWire could not be asked.
    no_audio: bool,
    volume_changed: Option<Instant>,
    /// The phone's level was just changed here.
    phone_changed: Option<Instant>,
    /// The mic's level was just changed here.
    mic_changed: Option<Instant>,
    /// Another mic was just picked (its id): until its own level is read,
    /// the Mic row's level is the old mic's, so the row takes no presses.
    mic_switching: Option<(u32, Instant)>,
    /// The mic test, once started; kept after it ends to say what it heard.
    test: Option<mic::Test>,
    /// When "Sleep now", or the phone row on a call (to hang up), was
    /// pressed once.
    confirm: Option<(Row, Instant)>,
    /// The volume to set next, taken by a thread of its own, so holding a
    /// direction sends one change at a time instead of a pile of them.
    volume_wanted: Arc<Mutex<Option<audio::OutputLevel>>>,
    /// The same for the phone's level: its streams and the level.
    phone_wanted: Arc<Mutex<Option<PhoneLevel>>>,
    /// The same for the mic's.
    mic_wanted: Arc<Mutex<Option<PhoneLevel>>>,
    /// How far the rows are scrolled, so the focused one is in view.
    scroll: f32,
    alive: Arc<AtomicBool>,
    /// What logind says about sleeping (`SLEEP_ASKING`...): when it is off,
    /// Sleep now says so instead of offering it.
    sleep: Arc<AtomicU8>,
    /// A TV is paired and run from here: "Turn off TV" has a row.
    tv: bool,
    /// Opened over the Settings page.
    over_settings: bool,
    /// Discord is open.
    discord: bool,
    /// YouTube is, in a session that can put it in the corner.
    youtube: bool,
    /// A video is open that can go to the corner.
    video: bool,
    /// Drawn over every window, on the home screen too (`quick_layered`).
    pub(super) raised: bool,
    /// Opened over something other than the home screen (over.rs).
    over: Option<Over>,
}

/// What the panel was opened over.
struct Over {
    /// Its tile, to close it by: none for a video, which B stops.
    app: Option<Item>,
    /// It has a keyboard of its own (Big Picture), so no row for ours.
    types: bool,
    /// It is a video: nothing to type into or point at.
    video: bool,
    /// The controllers are its pointer as it is.
    points: bool,
    /// It is a game whose size can be chosen (sharp.rs).
    sharp: bool,
}

impl Quick {
    fn rows(&self) -> Vec<Row> {
        let outputs = self.audio.as_ref().map_or(0, |audio| audio.outputs.len());
        let mut rows = vec![Row::Volume, Row::Mute];
        // Only worth a row when there is somewhere else for the sound to go.
        if outputs > 1 {
            rows.push(Row::Output);
        }
        let bluetooth = self.audio.as_ref().map(|audio| &audio.bluetooth);
        if bluetooth.is_some_and(|bluetooth| bluetooth.phone.is_some()) {
            rows.push(Row::Phone);
        }
        let mics = self.audio.as_ref().map(|audio| &audio.mics);
        if mics.is_some_and(|mics| mics.current().is_some()) {
            rows.push(Row::Mic);
        }
        if mics.is_some_and(|mics| mics.mics.len() > 1) {
            rows.push(Row::MicFrom);
        }
        // Not over a game: what it plays back would be lost in it.
        if self.over.is_none() && mics.is_some_and(|mics| !mics.mics.is_empty()) {
            rows.push(Row::MicTest);
        }
        if bluetooth.is_some_and(|bluetooth| bluetooth.headset.is_some()) {
            rows.push(Row::HeadsetMic);
        }
        if self.over.as_ref().is_some_and(|over| over.sharp) {
            rows.push(Row::Sharp);
        }
        if self.discord {
            rows.push(Row::Talking);
        }
        if self.youtube {
            rows.push(Row::Small);
        }
        if self.video {
            rows.push(Row::SmallVideo);
        }
        // A machine whose settings don't allow sleep has no use for either
        // row, but its timer can turn the TV off instead.
        let sleeps = self.sleep.load(Ordering::Relaxed) != SLEEP_OFF;
        if sleeps || self.tv {
            rows.push(Row::Timer);
        }
        if let Some(over) = &self.over {
            if !over.types && !over.video {
                rows.push(Row::Keyboard);
            }
            if !over.video && !over.points {
                rows.push(Row::Mouse);
            }
            rows.push(Row::GoHome);
            if over.app.is_some() {
                rows.push(Row::CloseApp);
            }
        }
        // Opened over the Settings page, "All settings" would only close
        // it and open it again.
        if !self.over_settings {
            rows.push(Row::Settings);
        }
        if self.tv {
            rows.push(Row::TurnOffTv);
        }
        if sleeps {
            rows.push(Row::SleepNow);
        }
        rows
    }

    pub(super) fn is_up(&self) -> bool {
        self.shown.up()
    }

    /// How much of it shows, 0 to 1.
    pub(super) fn shown(&self) -> f32 {
        self.shown.value_at(Instant::now())
    }

    pub(super) fn is_over(&self) -> bool {
        self.over.is_some()
    }

    fn confirming(&self, row: Row) -> bool {
        self.confirm.is_some_and(|(pressed, at)| pressed == row && at.elapsed() < CONFIRM_TIME)
    }

    fn phone(&self) -> Option<&phone::Phone> {
        self.audio.as_ref()?.bluetooth.phone.as_ref()
    }
}

impl Drop for Quick {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

impl Home {
    pub(super) fn quick_in_front(&self) -> bool {
        self.quick.as_ref().is_some_and(Quick::is_up)
    }

    /// The home button on the home screen: opens the panel, or closes it.
    pub(super) fn toggle_quick(&mut self, cx: &mut Context<Self>) {
        if self.quick_in_front() {
            self.close_quick(cx);
        } else {
            // The panel, the mouse and the keyboard each want the pads to
            // themselves, and the keyboard would be drawn over it.
            self.set_mouse(false, cx);
            self.close_keyboard(cx);
            self.open_quick(Row::Volume, cx);
        }
        self.sync_pads();
        self.sync_over(cx);
        cx.notify();
    }

    /// The volume a step up or down with the panel up: on its own row.
    pub(super) fn quick_volume(&mut self, up: bool, cx: &mut Context<Self>) {
        if let Some(quick) = self.quick.as_mut().filter(|quick| quick.row != Row::Volume) {
            quick.row = Row::Volume;
            quick.moved_at = Instant::now();
            quick.confirm = None;
        }
        self.quick_nav(if up { Nav::Right } else { Nav::Left }, cx);
    }

    /// Whether A is asked for a second time.
    pub(super) fn quick_asks(&self) -> bool {
        self.quick.as_ref().is_some_and(|quick| quick.confirm.is_some())
    }

    /// Mute with the panel up: on its own row too.
    pub(super) fn quick_mute(&mut self, cx: &mut Context<Self>) {
        if let Some(quick) = &mut self.quick {
            (quick.row, quick.moved_at, quick.confirm) = (Row::Mute, Instant::now(), None);
        }
        self.quick_nav(Nav::Select, cx);
    }

    /// What is in front, for a panel opened over it; None on the home screen.
    fn what_is_under(&self) -> Option<Over> {
        if self.screen.home_in_front() {
            return None;
        }
        let front = self.screen.active.as_ref().filter(|_| !self.screen.player_in_front());
        // Every open app has a tile on the first shelf (`place_running_games`).
        let its = |item: &&Item| front.is_some_and(|front| item.window.as_ref().is_some_and(|find| find.finds(front)));
        Some(Over {
            app: self.shelves[0].items.iter().find(its).cloned(),
            types: self.screen.steam_ui_in_front(),
            video: self.screen.player_in_front(),
            points: self.screen.pointer_in_front() && !self.mouse_on(),
            sharp: self.sharp_choice().is_some(),
        })
    }

    /// What the panel was opened over has gone: nothing left to close.
    pub(super) fn settle_quick_app(&mut self) {
        let gone = |home: &Self| {
            let over = home.quick.as_ref().and_then(|quick| quick.over.as_ref());
            over.and_then(|over| over.app.as_ref()).is_some_and(|app| !home.running(app))
        };
        // A video that ended under the panel, or an app's that closed.
        let (video, youtube) = (self.playback.is_some(), self.screen.youtube_open());
        if let Some(quick) = &mut self.quick {
            quick.video &= video;
            quick.youtube &= youtube;
        }
        if gone(self)
            && let Some(quick) = &mut self.quick
            && let Some(over) = &mut quick.over
        {
            over.app = None;
            if quick.row == Row::CloseApp {
                quick.row = Row::Volume;
            }
        }
    }

    fn open_quick(&mut self, row: Row, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        // A game waiting on its last run (looked for, asked about or being
        // ended) is not started over quick settings.
        self.cancel_pending_steam();
        self.hide_level();
        sound::play(Sound::Select);
        let alive = Arc::new(AtomicBool::new(true));
        let volume_wanted = Arc::new(Mutex::new(None));
        {
            let (wanted, alive, events) = (volume_wanted.clone(), alive.clone(), self.events.clone());
            std::thread::spawn(move || {
                volume_loop(wanted, alive.clone(), |(of, volume): audio::OutputLevel| {
                    // Not set (the sound went elsewhere, or the output went away): what is there now is read.
                    if audio::set_volume(of, volume).is_err() {
                        let _ = events.unbounded_send(Event::QuickAudio(alive.clone(), audio::read_all()));
                    }
                })
            });
        }
        let phone_wanted = Arc::new(Mutex::new(None));
        {
            let (wanted, alive) = (phone_wanted.clone(), alive.clone());
            std::thread::spawn(move || {
                volume_loop(wanted, alive, |(streams, volume): PhoneLevel| {
                    let _ = phone::set_volume(&streams, volume);
                })
            });
        }
        let mic_wanted = Arc::new(Mutex::new(None));
        {
            let (wanted, alive) = (mic_wanted.clone(), alive.clone());
            std::thread::spawn(move || {
                volume_loop(wanted, alive, |(nodes, volume): PhoneLevel| {
                    let _ = mic::set_volume(&nodes, volume);
                })
            });
        }
        self.read_quick_audio(alive.clone());
        // Kept on the home screen after the panel closes: a timer set before
        // the answer came must still know it at the end (`sleep_tick`).
        let sleep = self.sleep_answer.clone();
        self.ask_sleep();
        self.quick = Some(Quick {
            row,
            shown: Presence::entering_at(motion::ENTER, motion::LEAVE, Instant::now()),
            moved_at: Instant::now(),
            audio: None,
            no_audio: false,
            volume_changed: None,
            phone_changed: None,
            mic_changed: None,
            mic_switching: None,
            test: None,
            confirm: None,
            volume_wanted,
            phone_wanted,
            mic_wanted,
            scroll: 0.,
            alive,
            sleep,
            tv: crate::tv::paired(),
            over_settings: self.settings.is_some(),
            discord: self.discord_open(),
            youtube: self.can_shrink_youtube(),
            video: self.can_shrink_video(cx),
            raised: self.screen.small || self.screen.small_video,
            over: self.what_is_under(),
        });
        // Its presses are its own.
        self.sync_browser(cx);
        // Frames while it slides in; the half-second repaint does the rest.
        cx.notify();
    }

    /// Closes the panel without a sound: nobody pressed anything.
    pub(super) fn put_quick_away(&mut self, cx: &mut Context<Self>) {
        if let Some(quick) = self.quick.as_mut().filter(|quick| quick.is_up()) {
            quick.shown.hide_at(Instant::now());
            quick.alive.store(false, Ordering::Relaxed);
            // A test going on stops with the panel.
            quick.test = None;
            // The pointer that was on under it is back, drawn too.
            self.sync_browser(cx);
        }
    }

    pub(super) fn close_quick(&mut self, cx: &mut Context<Self>) {
        if self.quick.as_ref().is_some_and(|quick| quick.is_up()) {
            sound::play(Sound::Back);
        }
        self.put_quick_away(cx);
    }

    /// For screenshots (`MOLCAJETE_PREVIEW_QUICK`): the panel open at a row
    /// ("sleep", "output"...), or at the volume.
    pub(super) fn preview_quick(&mut self, what: &str, cx: &mut Context<Self>) {
        self.open_quick(Row::named(what).unwrap_or(Row::Volume), cx);
    }

    /// Reads the sound now, then every few seconds until the panel closes:
    /// a headset that connects while it is up gets its row, and a volume
    /// changed elsewhere shows.
    fn read_quick_audio(&self, alive: Arc<AtomicBool>) {
        let events = self.events.clone();
        std::thread::spawn(move || {
            while alive.load(Ordering::Relaxed) {
                if events.unbounded_send(Event::QuickAudio(alive.clone(), audio::read_all())).is_err() {
                    return;
                }
                std::thread::sleep(AUDIO_EVERY);
            }
        });
    }

    pub(super) fn on_quick_audio(&mut self, panel: &Arc<AtomicBool>, audio: Result<audio::Audio, String>) {
        let Some(quick) = self.quick.as_mut().filter(|quick| Arc::ptr_eq(&quick.alive, panel) && quick.is_up()) else { return };
        let mut audio = match audio {
            Ok(audio) => audio,
            Err(error) => {
                eprintln!("molcajete: quick settings could not read the sound: {error}");
                quick.no_audio = quick.audio.is_none();
                return;
            }
        };
        // Just changed here: keep the volume as set, the read may be older.
        // Not when the sound went elsewhere: the new output has its own.
        if let (Some(old), Some(at)) = (&quick.audio, quick.volume_changed)
            && at.elapsed() < VOLUME_SETTLE
            && old.volume_of.is_some()
            && old.volume_of == audio.volume_of
        {
            audio.volume = old.volume;
            audio.muted = old.muted;
        }
        // The same for the phone's level, while the same sound is coming.
        if let (Some(old), Some(new), Some(at)) =
            (quick.audio.as_ref().and_then(|audio| audio.bluetooth.phone.as_ref()), audio.bluetooth.phone.as_mut(), quick.phone_changed)
            && at.elapsed() < VOLUME_SETTLE
            && old.streams == new.streams
        {
            new.volume = old.volume;
            new.muted = old.muted;
        }
        // The same for the mic's, while the same mic is used.
        if let (Some(old), Some(at)) = (&quick.audio, quick.mic_changed)
            && at.elapsed() < VOLUME_SETTLE
            && old.mics.current().map(|mic| mic.id) == audio.mics.current().map(|mic| mic.id)
        {
            audio.mics.volume = old.mics.volume;
            audio.mics.muted = old.mics.muted;
        }
        // The picked mic's own level has come, or the switch is taken as
        // failed after a while.
        if let Some((id, at)) = quick.mic_switching
            && (audio.mics.current().is_some_and(|mic| mic.id == id) || at.elapsed() > VOLUME_SETTLE * 2)
        {
            quick.mic_switching = None;
        }
        // A first A to hang up was for the call shown then: another call
        // (one on hold taking its place) needs its own.
        let call = |audio: Option<&audio::Audio>| audio.and_then(|audio| audio.bluetooth.phone.as_ref()?.call.clone());
        if quick.confirm.is_some_and(|(row, _)| row == Row::Phone) && call(quick.audio.as_ref()) != call(Some(&audio)) {
            quick.confirm = None;
        }
        // A call ringing when the panel opens is what it was opened for.
        let first = quick.audio.is_none();
        let ringing = audio.bluetooth.phone.as_ref().and_then(|phone| phone.call.as_ref()).is_some_and(|call| call.state == phone::CallState::Ringing);
        quick.audio = Some(audio);
        if first && ringing && quick.row == Row::Volume {
            quick.row = Row::Phone;
        }
        let rows = quick.rows();
        if !rows.contains(&quick.row) {
            quick.row = rows[0];
        }
    }

    /// Every press while the panel is up.
    /// Clicked on: whether A is to be pressed on it. One with arrows is only
    /// focused first, which is when they are there.
    pub(super) fn quick_point(&mut self, index: usize) -> bool {
        let Some(quick) = self.quick.as_mut() else { return false };
        let Some(row) = quick.rows().get(index).copied() else { return false };
        let was = quick.row == row;
        if !was {
            (quick.row, quick.moved_at, quick.confirm) = (row, Instant::now(), None);
            sound::play(Sound::Move);
        }
        match row {
            Row::Volume => false,
            Row::Output | Row::MicFrom | Row::Timer | Row::Talking | Row::Sharp => was,
            _ => true,
        }
    }

    /// The slider of the row at `index` clicked or dragged to `level`: as
    /// many presses of left or right as it takes.
    pub(super) fn quick_slide(&mut self, index: usize, level: usize, cx: &mut Context<Self>) {
        let Some(quick) = self.quick.as_mut() else { return };
        let Some(row) = quick.rows().get(index).copied() else { return };
        let Some(audio) = quick.audio.as_ref() else { return };
        let (at, muted) = match row {
            Row::Volume => (audio.volume, audio.muted),
            Row::Mic => (audio.mics.volume, audio.mics.muted),
            Row::Phone => match quick.phone() {
                Some(phone) => (phone.volume, false),
                None => return,
            },
            _ => return,
        };
        let now = Instant::now();
        if quick.row != row {
            (quick.row, quick.moved_at, quick.confirm) = (row, now, None);
        }
        // Muted, its bar is empty: a click on it is to have it heard, there.
        if muted && (level == 0 || quick.mic_switching.is_some() && row == Row::Mic) {
            return;
        }
        if muted && let Some(audio) = quick.audio.as_mut() {
            if row == Row::Mic {
                audio.mics.muted = false;
                let nodes = audio.mics.nodes();
                std::thread::spawn(move || mic::set_mute(&nodes, false));
                quick.mic_changed = Some(now);
            } else {
                audio.muted = false;
                mute_later(self.events.clone(), quick.alive.clone(), audio.volume_of, false);
                quick.volume_changed = Some(now);
            }
        }
        let step = level as i32 - (at * crate::spot::LEVELS as f32).round() as i32;
        if step != 0 {
            self.quick_press(if step < 0 { Nav::Left } else { Nav::Right }, step, cx);
        }
    }

    pub(super) fn quick_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.quick_press(nav, if nav == Nav::Left { -1 } else { 1 }, cx);
    }

    /// `step` is how far left or right goes: more than one only where a
    /// slider was clicked.
    fn quick_press(&mut self, nav: Nav, step: i32, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        let Some(quick) = self.quick.as_mut() else { return };
        let rows = quick.rows();
        // Focus on a row that is not shown (Sound to, before the outputs
        // are read) is on the first one: where its mark is drawn.
        if !rows.contains(&quick.row) {
            quick.row = rows[0];
        }
        let at = rows.iter().position(|row| *row == quick.row).unwrap_or(0);
        let now = Instant::now();
        match nav {
            Nav::Up | Nav::Down => {
                let to = if nav == Nav::Up { at.checked_sub(1) } else { (at + 1 < rows.len()).then_some(at + 1) };
                match to {
                    Some(to) => {
                        quick.row = rows[to];
                        quick.moved_at = now;
                        quick.confirm = None;
                        sound::play(Sound::Move);
                    }
                    None => sound::play(Sound::Bump),
                }
            }
            Nav::Back | Nav::HomeButton => self.close_quick(cx),
            Nav::Left | Nav::Right | Nav::Select => {
                let row = quick.row;
                match row {
                    Row::Volume if nav != Nav::Select => {
                        if let Some(audio) = quick.audio.as_mut() {
                            let Some(to) = next_volume(audio.volume, audio.muted, step) else {
                                sound::play(Sound::Bump);
                                cx.notify();
                                return;
                            };
                            // Turning it up means wanting to hear it.
                            let of = audio.volume_of;
                            if step > 0 && audio.muted {
                                audio.muted = false;
                                mute_later(self.events.clone(), quick.alive.clone(), of, false);
                            }
                            // Only a change is set: up while muted above 100
                            // unmutes and leaves the volume where it was.
                            if to != audio.volume {
                                audio.volume = to;
                                *quick.volume_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((of, to));
                            }
                            quick.volume_changed = Some(now);
                            sound::play(Sound::Move);
                        }
                    }
                    Row::Mute => {
                        if let Some(audio) = quick.audio.as_mut() {
                            audio.muted = !audio.muted;
                            let (of, muted) = (audio.volume_of, audio.muted);
                            quick.volume_changed = Some(now);
                            mute_later(self.events.clone(), quick.alive.clone(), of, muted);
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Output => {
                        if let Some(audio) = quick.audio.as_mut()
                            && let Some(id) = switch_output(&mut audio.outputs, step)
                        {
                            // The new output's own volume comes back with the read.
                            quick.volume_changed = None;
                            let (events, panel) = (self.events.clone(), quick.alive.clone());
                            std::thread::spawn(move || {
                                let _ = audio::set_default(id);
                                // The volume is the new output's own.
                                let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read_all()));
                            });
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Phone => self.phone_press(nav, step, now),
                    Row::Mic if quick.mic_switching.is_some() => sound::play(Sound::Bump),
                    Row::Mic => {
                        if let Some(mics) = quick.audio.as_mut().map(|audio| &mut audio.mics) {
                            if nav == Nav::Select {
                                mics.muted = !mics.muted;
                                let (nodes, muted) = (mics.nodes(), mics.muted);
                                std::thread::spawn(move || mic::set_mute(&nodes, muted));
                                quick.mic_changed = Some(now);
                                sound::play(Sound::Select);
                            } else if let Some(to) = next_volume(mics.volume, mics.muted, step) {
                                // Turning it up means wanting to be heard.
                                if step > 0 && mics.muted {
                                    mics.muted = false;
                                    let nodes = mics.nodes();
                                    std::thread::spawn(move || mic::set_mute(&nodes, false));
                                }
                                if to != mics.volume {
                                    mics.volume = to;
                                    *quick.mic_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((mics.nodes(), to));
                                }
                                quick.mic_changed = Some(now);
                                sound::play(Sound::Move);
                            } else {
                                sound::play(Sound::Bump);
                            }
                        }
                    }
                    Row::MicFrom => {
                        if let Some(audio) = quick.audio.as_mut()
                            && let Some(id) = mic::switch(&mut audio.mics.mics, step)
                        {
                            // The new mic's own level comes back with the
                            // read; a level still waiting to be set was the
                            // old mic's.
                            quick.mic_changed = None;
                            quick.mic_switching = Some((id, now));
                            *quick.mic_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                            // A test of the old mic says nothing of the new one.
                            quick.test = None;
                            let (events, panel) = (self.events.clone(), quick.alive.clone());
                            std::thread::spawn(move || {
                                let _ = mic::set_default(id);
                                let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read_all()));
                            });
                            sound::play(Sound::Select);
                        } else {
                            sound::play(Sound::Bump);
                        }
                    }
                    Row::MicTest if nav == Nav::Select => {
                        if quick.test.as_ref().is_some_and(mic::Test::running) {
                            sound::play(Sound::Bump);
                        } else {
                            sound::play(Sound::Select);
                            quick.test = Some(mic::Test::start());
                        }
                    }
                    Row::HeadsetMic => {
                        if let Some(audio) = quick.audio.as_mut() {
                            audio.headset_mic = match nav {
                                Nav::Left => false,
                                Nav::Right => true,
                                _ => !audio.headset_mic,
                            };
                            let on = audio.headset_mic;
                            if let Some(shown) = audio.bluetooth.headset.as_mut().filter(|_| !on) {
                                shown.mic_in_use = false;
                            }
                            let (events, panel) = (self.events.clone(), quick.alive.clone());
                            std::thread::spawn(move || {
                                if let Err(error) = phone::set_headset_mic(on) {
                                    eprintln!("molcajete: could not turn the headset mic {}: {error}", if on { "on" } else { "off" });
                                }
                                let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read_all()));
                            });
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Timer => {
                        let current = self.sleep.at();
                        // A goes round; left and right stop at the ends.
                        // A and a fresh press go round; a held one stops at the end.
                        let next = crate::input::cycle(current, self.sleep.count(), nav != Nav::Left, self.repeating && nav != Nav::Select);
                        if next == current {
                            sound::play(Sound::Bump);
                        } else {
                            self.sleep.pick(next, now);
                            sound::play(Sound::Move);
                        }
                    }
                    Row::Talking => {
                        let all = Show::ALL;
                        let at = all.iter().position(|show| *show == self.talking.show).unwrap_or(0);
                        let next = crate::input::cycle(at, all.len(), nav != Nav::Left, self.repeating && nav != Nav::Select);
                        if next == at {
                            sound::play(Sound::Bump);
                        } else {
                            self.show_talking(all[next], cx);
                            sound::play(Sound::Move);
                        }
                    }
                    Row::Sharp => {
                        if let Some((on, _)) = self.sharp_choice() {
                            let next = crate::input::cycle(on as usize, 2, nav != Nav::Left, self.repeating && nav != Nav::Select) == 1;
                            sound::play(if next == on { Sound::Bump } else { Sound::Move });
                            if next != on {
                                self.set_sharp(next);
                            }
                        }
                    }
                    Row::Small if self.screen.small => {
                        self.grow_youtube();
                        sound::play(Sound::Move);
                    }
                    // The panel goes: it would be over the corner.
                    Row::Small => {
                        self.put_quick_away(cx);
                        self.shrink_youtube(cx);
                    }
                    Row::SmallVideo if self.corner.is_some_and(super::small_video::Corner::small) => {
                        self.grow_video(false, cx);
                        sound::play(Sound::Move);
                    }
                    Row::SmallVideo => {
                        self.put_quick_away(cx);
                        self.shrink_video(cx);
                    }
                    Row::Keyboard if nav == Nav::Select => {
                        self.put_quick_away(cx);
                        self.open_keyboard(cx);
                    }
                    Row::Mouse if nav == Nav::Select => {
                        self.put_quick_away(cx);
                        self.set_mouse(true, cx);
                    }
                    Row::GoHome if nav == Nav::Select => {
                        self.close_quick(cx);
                        self.come_home(cx);
                    }
                    Row::CloseApp if nav == Nav::Select => {
                        // Twice: a game may not have saved.
                        if quick.confirming(Row::CloseApp) {
                            let app = quick.over.as_mut().and_then(|over| over.app.take());
                            self.close_quick(cx);
                            if let Some(app) = app {
                                self.stop_item(&app);
                            }
                        } else {
                            quick.confirm = Some((Row::CloseApp, now));
                            sound::play(Sound::Select);
                        }
                    }
                    Row::Settings if nav == Nav::Select => {
                        let under = quick.over.as_ref().map(|over| (over.video, over.app.clone()));
                        let over = self.quick_over();
                        // The desktop is left for good.
                        let under = under.filter(|_| over && !self.on_desktop());
                        self.close_quick(cx);
                        // Settings is a page of the home screen's.
                        if over {
                            self.come_home(cx);
                        }
                        if self.settings.is_none() {
                            self.open_settings(cx);
                            self.settings_over(under);
                        }
                    }
                    Row::TurnOffTv if nav == Nav::Select => {
                        sound::play(Sound::Select);
                        self.put_quick_away(cx);
                        crate::tv::ask(crate::tv::Ask::TurnOff(None));
                    }
                    Row::SleepNow if nav == Nav::Select => {
                        let sleep = quick.sleep.load(Ordering::Relaxed);
                        // Off, or still being asked when the second A comes:
                        // stopping a video for a sleep that may not come.
                        if sleep == SLEEP_OFF || (sleep == SLEEP_ASKING && quick.confirming(Row::SleepNow)) {
                            sound::play(Sound::Bump);
                        } else if quick.confirming(Row::SleepNow) {
                            self.close_quick(cx);
                            self.go_to_sleep(cx);
                        } else {
                            quick.confirm = Some((Row::SleepNow, now));
                            sound::play(Sound::Select);
                        }
                    }
                    _ => sound::play(Sound::Bump),
                }
            }
            _ => {}
        }
        // Closed over a game: the pads are the game's again.
        self.sync_pads();
        cx.notify();
    }

    /// A press on the phone row. On a call, A answers one ringing, or ends
    /// the call when pressed twice. Otherwise left and right set the level
    /// of the phone's sound in the mix (a call's too), and A mutes it.
    fn phone_press(&mut self, nav: Nav, step: i32, now: Instant) {
        let events = self.events.clone();
        let Some(quick) = self.quick.as_mut() else { return };
        let confirming = quick.confirming(Row::Phone);
        let Some(phone) = quick.audio.as_mut().and_then(|audio| audio.bluetooth.phone.as_mut()) else { return };
        if nav == Nav::Select
            && let Some(call) = phone.call.clone()
        {
            if call.state != phone::CallState::Ringing && !confirming {
                quick.confirm = Some((Row::Phone, now));
                sound::play(Sound::Select);
                return;
            }
            quick.confirm = None;
            let panel = quick.alive.clone();
            std::thread::spawn(move || {
                if let Err(error) = phone::answer_or_end(&call) {
                    eprintln!("molcajete: could not answer or end the call: {error}");
                }
                let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read_all()));
            });
            sound::play(Sound::Select);
            return;
        }
        // Nothing coming from it: nothing to set.
        if phone.streams.is_empty() {
            sound::play(Sound::Bump);
            return;
        }
        if nav == Nav::Select {
            phone.muted = !phone.muted;
            let (streams, muted) = (phone.streams.clone(), phone.muted);
            quick.phone_changed = Some(now);
            std::thread::spawn(move || phone::set_mute(&streams, muted));
            sound::play(Sound::Select);
            return;
        }
        let Some(to) = next_volume(phone.volume, phone.muted, step) else {
            sound::play(Sound::Bump);
            return;
        };
        if step > 0 && phone.muted {
            phone.muted = false;
            let streams = phone.streams.clone();
            std::thread::spawn(move || phone::set_mute(&streams, false));
        }
        if to != phone.volume {
            phone.volume = to;
            *quick.phone_wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((phone.streams.clone(), to));
        }
        quick.phone_changed = Some(now);
        sound::play(Sound::Move);
    }

    /// Stops the video, so Jellyfin keeps its place and nothing plays on
    /// after waking, then sleeps.
    pub(super) fn go_to_sleep(&mut self, cx: &mut Context<Self>) {
        if self.player.is_some() {
            // Sleeps once its last position has reached Jellyfin (the
            // playback's Stopped), or after `STOP_WAIT` if that never comes.
            self.sleep_after_stop = Some((self.playback, Instant::now() + STOP_WAIT));
            crate::jellyfin::stop_player();
            self.close_player(cx);
        } else {
            self.suspend();
        }
    }

    pub(super) fn quick_view(&mut self, window: &mut Window, k: f32, dx: f32, dy: f32) -> Option<AnyElement> {
        let now = Instant::now();
        let quick = self.quick.as_ref()?;
        if quick.shown.gone_at(now) {
            self.quick = None;
            return None;
        }
        let shown = quick.shown.value_at(now);
        // The test's meter moves every frame while it runs.
        let testing = quick.test.as_ref().is_some_and(mic::Test::running);
        if quick.shown.moving_at(now) || ease(quick.moved_at, MOVE_TIME) < 1. || testing {
            window.request_animation_frame();
        }
        let u = |x: f32| px(x * k);
        let moved = ease(quick.moved_at, MOVE_TIME);
        let rows = quick.rows();
        let focus = if rows.contains(&quick.row) { quick.row } else { rows[0] };
        let (row_views, heights): (Vec<Div>, Vec<f32>) = rows.iter().enumerate().map(|(index, row)| self.quick_row(index, *row, *row == focus, moved, k)).unzip();
        let at = rows.iter().position(|row| *row == focus).unwrap_or(0);
        let scroll = scroll_to(quick.scroll, &heights, at);
        let below = rows_below(scroll, &heights);
        if let Some(quick) = self.quick.as_mut() {
            quick.scroll = scroll;
        }

        let status = &self.status;
        let header = div()
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .child(div().text_size(u(52.)).text_color(rgb(TEXT)).child("Quick settings"))
                    .child(div().text_size(u(40.)).text_color(rgb(SUBTEXT)).child(crate::clock::now())),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(26.))
                    .child(corner::link_view(&status.link, k, true))
                    .children(status.pads.iter().map(|pad| corner::pad_view(pad, k))),
            );
        let panel = spot::panel(div())
            .absolute()
            // As tall as to cover a page's own line of buttons and its clock.
            .top(u(36. + dy))
            .right(u(72. - dx - (1. - shown) * 80.))
            .w(u(WIDTH))
            .h(u(1008.))
            .px(u(56.))
            .py(u(48.))
            .flex()
            .flex_col()
            .justify_between()
            .rounded(u(28.))
            .bg(hsla(0., 0., 0., 1.))
            .border_2()
            .border_color(hsla(0., 0., 1., 0.16))
            .opacity(shown)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(40.))
                    .child(header)
                    // Wider than the rows, so the focus mark beside them, and
                    // what lights up under a mouse, are not cut off with what
                    // scrolls out.
                    .child(
                        div()
                            .relative()
                            .h(u(ROWS_HEIGHT))
                            .mx(u(-48.))
                            .px(u(48.))
                            .overflow_hidden()
                            .child(div().relative().top(u(-scroll)).flex().flex_col().gap(u(ROW_GAP)).children(row_views))
                            // More rows above or below fade out rather than
                            // being cut through.
                            .children((scroll > 0.).then(|| fade(180., k).top_0()))
                            .children((scroll < rows_tall(&heights) - ROWS_HEIGHT).then(|| fade(0., k).bottom_0())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(icons::line([Button::B.into(), "or".into(), Button::Home.into(), "to close".into()], u(26.), rgb(OVERLAY)))
                    // Said too: between two rows the fade alone shows nothing.
                    .children((below > 0).then(|| div().text_size(u(24.)).text_color(rgb(OVERLAY)).child(format!("{below} more below")))),
            );
        // The screen behind steps back while the panel is up.
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .bg(hsla(0., 0., 0., 0.45 * shown))
                .child(panel)
                .into_any_element(),
        )
    }

    /// One row, and how tall it is (for scrolling).
    fn quick_row(&self, index: usize, row: Row, focused: bool, moved: f32, k: f32) -> (Div, f32) {
        let u = |x: f32| px(x * k);
        let quick = self.quick.as_ref().expect("the panel is open");
        let hue = LAVENDER;
        let words = if focused { rgb(TEXT) } else { rgb(TEXT).opacity(0.66) };
        let tone = if focused { rgb(hue) } else { rgb(TEXT).opacity(0.6) };
        let text = |text: String| div().text_size(u(34.)).text_color(tone).child(text);
        let arrows = |value: String| if focused { spot::arrows(value, u(34.), tone) } else { text(value) };
        let audio = quick.audio.as_ref();
        let waiting = || text(if quick.no_audio { "Not available".into() } else { "…".into() });
        let level = |volume: f32, muted: bool| {
            div()
                .flex()
                .items_center()
                .gap(u(18.))
                .child(div().relative().child(meter(if muted { 0. } else { volume }, hue, focused, k)).child(spot::slider(index, k)))
                .child(div().w(u(56.)).flex().justify_end().child(text(format!("{:.0}", volume * 100.))))
        };
        let more = || text(if focused { "›".into() } else { String::new() });
        // A line under the label with a button drawn in it: "Press (A) to answer".
        let mut hint: Option<[icons::Part; 3]> = None;
        let mut confirming = false;
        // The mic lets nothing through: said in red, as a warning.
        let mut alarm = false;
        let (label_text, sub, right): (String, Option<String>, Div) = match row {
            Row::Volume => (
                "Volume".into(),
                None,
                match audio {
                    Some(audio) => level(audio.volume, audio.muted),
                    None => waiting(),
                },
            ),
            Row::Mute => ("Mute".into(), None, match audio {
                Some(audio) => switch(audio.muted, hue, k),
                None => waiting(),
            }),
            Row::Output => {
                let name = audio
                    .and_then(|audio| audio.outputs.iter().find(|output| output.default))
                    .map_or_else(|| "–".to_string(), |output| audio::friendly(&output.name));
                // A long name (a headset's own) is cut short between its
                // arrows rather than pushed out of the panel.
                ("Sound to".into(), None, arrows(name).min_w_0().truncate())
            }
            Row::Phone => match quick.phone() {
                None => ("Phone".into(), None, waiting()),
                Some(phone) => match &phone.call {
                    Some(call) if call.state == phone::CallState::Ringing => {
                        // A is for the row with the focus.
                        hint = focused.then(|| ["Press".into(), Button::A.into(), "to answer".into()]);
                        let label = if call.who.is_empty() { "Phone call".to_string() } else { format!("Call from {}", call.who) };
                        (label, None, more())
                    }
                    Some(call) => {
                        confirming = quick.confirming(Row::Phone);
                        if confirming {
                            hint = Some(["Press".into(), Button::A.into(), "again to hang up".into()]);
                        } else if focused {
                            hint = Some(["Press".into(), Button::A.into(), "to hang up".into()]);
                        }
                        let label = match call.state {
                            phone::CallState::Calling => "Calling…",
                            phone::CallState::Held => "Call on hold",
                            _ => "On a call",
                        };
                        let sub = (!call.who.is_empty()).then(|| call.who.clone());
                        let right = if phone.streams.is_empty() { text(String::new()) } else { level(phone.volume, phone.muted) };
                        (label.into(), sub, right)
                    }
                    None if phone.streams.is_empty() => ("Phone".into(), Some(format!("Nothing playing on {}", phone.name)), text(String::new())),
                    None => {
                        // Short, beside the meter: which phone is said while it is quiet.
                        ("Phone".into(), Some(if phone.muted { "Muted" } else { "Playing" }.into()), level(phone.volume, phone.muted))
                    }
                },
            },
            Row::Mic => {
                let mics = audio.map(|audio| &audio.mics);
                let sub = mics.map(|mics| {
                    if mics.muted {
                        "Muted: nobody hears you".to_string()
                    } else if mic::silent(mics) {
                        "At 0: nobody hears you".to_string()
                    } else {
                        mics.current().map_or_else(String::new, |mic| mic::friendly(&mic.name))
                    }
                });
                alarm = mics.is_some_and(mic::silent);
                if focused && mics.is_some_and(|mics| mics.muted) {
                    hint = Some(["Press".into(), Button::A.into(), "to unmute".into()]);
                }
                let right = match mics {
                    Some(mics) => level(mics.volume, mics.muted),
                    None => waiting(),
                };
                ("Mic".into(), sub, right)
            }
            Row::MicFrom => {
                let name = audio.and_then(|audio| audio.mics.current()).map_or_else(|| "–".to_string(), |mic| mic::friendly(&mic.name));
                ("Mic from".into(), None, arrows(name).min_w_0().truncate())
            }
            Row::MicTest => {
                let test = quick.test.as_ref();
                let stage = test.map(mic::Test::stage);
                let sub = match stage {
                    Some(mic::Stage::Recording) => {
                        let left = mic::TEST_TIME.saturating_sub(test.map_or(Duration::ZERO, |test| test.started.elapsed()));
                        format!("Listening: say something · {}", left.as_millis().div_ceil(1000))
                    }
                    Some(mic::Stage::Playing) => "Playing back what it heard".into(),
                    Some(mic::Stage::Heard(true)) => "It heard you".into(),
                    Some(mic::Stage::Heard(false)) => "It heard nothing: check its level and mute".into(),
                    Some(mic::Stage::Failed) => "Could not record from it".into(),
                    None => "Records 5 seconds, then plays them back".into(),
                };
                if focused && !test.is_some_and(mic::Test::running) {
                    let again = if test.is_some() { "to test again" } else { "to start" };
                    hint = Some(["Press".into(), Button::A.into(), again.into()]);
                }
                let right = match test.filter(|test| test.running()) {
                    Some(test) => meter(test.level(), hue, true, k),
                    None => more(),
                };
                ("Test mic".into(), Some(sub), right)
            }
            Row::HeadsetMic => {
                let on = audio.is_some_and(|audio| audio.headset_mic);
                let in_use = audio.and_then(|audio| audio.bluetooth.headset.as_ref()).is_some_and(|headset| headset.mic_in_use);
                let sub = match (on, in_use) {
                    (true, true) => "In use: sound is at call quality",
                    (true, false) => "Calls and voice chat use it",
                    (false, _) => "Off: sound stays at full quality",
                };
                ("Headset mic".into(), Some(sub.into()), switch(on, hue, k))
            }
            Row::Timer => {
                let now = Instant::now();
                let tv = self.timer_ends() == sleep::Ends::TvOff;
                let sub = self.sleep.left(now).map(|left| {
                    let unix = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) + left.as_secs();
                    let what = if tv { "TV off" } else { "Sleeps" };
                    format!("{what} at {} · {} left", crate::clock::at(unix as i64), sleep::left_words(left))
                });
                let after = self.sleep.after_video().then(|| if tv { "The TV goes off when it ends" } else { "Sleeps when it ends" }.to_string());
                let sub = sub.or(after).or_else(|| tv.then(|| "Turns the TV off after a while".into()));
                ("Sleep timer".into(), sub, arrows(self.sleep.words()))
            }
            Row::Talking => {
                let (choice, sub) = self.talking.show.words();
                ("Discord call".into(), Some(sub.into()), arrows(choice.into()))
            }
            Row::Sharp => {
                let (on, sizes) = self.sharp_choice().unwrap_or_default();
                let [layout, own] = sizes;
                // Minecraft's menus are drawn so many pixels large, and half
                // the size they were when there are twice as many.
                let minecraft = self.screen.active.as_ref().is_some_and(crate::windows::is_minecraft);
                let sub = match (on, minecraft) {
                    (false, _) => format!("{own} is sharper, and more work"),
                    (true, true) => "Small menus? Turn up its GUI Scale".to_string(),
                    (true, false) => "Some games need starting again".to_string(),
                };
                ("Game's picture".into(), Some(sub), arrows(if on { own } else { layout }))
            }
            Row::Small => {
                let small = self.screen.small;
                let sub = if small { "It goes back to YouTube, which plays on" } else { "Its video, over anything; or Y in YouTube" };
                ("YouTube in the corner".into(), Some(sub.into()), switch(small, hue, k))
            }
            Row::SmallVideo => {
                let small = self.video_small();
                let sub = if small { "Turned off, it waits on the Home row" } else { "Over anything; or Y while it plays" };
                ("Video in the corner".into(), Some(sub.into()), switch(small, hue, k))
            }
            Row::Keyboard => ("Keyboard".into(), Some("Or Select + Y".into()), more()),
            Row::Mouse => ("Controller as a mouse".into(), Some("Or Select + B, which also ends it".into()), more()),
            Row::GoHome => ("Home screen".into(), Some("Or Select + Start; this stays open".into()), more()),
            Row::CloseApp => {
                confirming = quick.confirming(Row::CloseApp);
                if confirming {
                    hint = Some(["Press".into(), Button::A.into(), "again: anything not saved is lost".into()]);
                }
                let app = quick.over.as_ref().and_then(|over| over.app.as_ref());
                (format!("Close {}", app.map_or("this app", |app| &app.title)), None, more())
            }
            Row::Settings => ("All settings".into(), None, more()),
            Row::TurnOffTv => ("Turn off TV".into(), None, more()),
            Row::SleepNow => {
                confirming = quick.confirming(Row::SleepNow);
                if confirming {
                    hint = Some(["Press".into(), Button::A.into(), "again to sleep".into()]);
                }
                ("Sleep now".into(), None, more())
            }
        };
        let label_color = if confirming || alarm { rgb(RED) } else { words };
        let grow = if focused { moved } else { 0. };
        let hint = hint.map(|parts| icons::line(parts, u(26.), rgb(TEXT).opacity(0.5)));
        let height = 84. + 28. * (sub.is_some() as u8 + hint.is_some() as u8) as f32;
        let view = div()
            .relative()
            .h(u(height))
            .flex()
            .items_center()
            .justify_between()
            .gap(u(24.))
            .child(spot::past(Spot::Row(index), u(18.), u(20.)))
            .child(div().absolute().left(u(-36.)).top(u(height / 2. - 5.)).w(u(22. * grow)).h(u(10.)).rounded(u(5.)).bg(rgb(hue)));
        // Sound to's value (a headset's own long name) is what gives way;
        // on the other rows the words do, cut short, and the meter stays.
        let label = div().flex().flex_col();
        let picker = matches!(row, Row::Output | Row::MicFrom);
        let label = if picker { label.flex_none() } else { label.min_w_0() };
        let right = if picker { div().min_w_0().child(right) } else { div().flex_none().child(right) };
        let view = view
            .child(
                label
                    .child(div().text_size(u(40.)).text_color(label_color).truncate().child(label_text))
                    .children(sub.map(|sub| div().text_size(u(26.)).text_color(rgb(TEXT).opacity(0.5)).truncate().child(sub)))
                    .children(hint),
            )
            .child(right);
        (view, height)
    }
}

impl Home {
    /// Asks logind whether this machine may sleep, for `sleep_answer`.
    fn ask_sleep(&self) {
        let sleep = self.sleep_answer.clone();
        // Only the latest ask's answer counts.
        let asks = self.sleep_asks.clone();
        let ask = asks.fetch_add(1, Ordering::Relaxed) + 1;
        std::thread::spawn(move || {
            let answer = match power::sleep_allowed() {
                Some(true) => SLEEP_ON,
                Some(false) => SLEEP_OFF,
                // Not known: offered as before, and a failure says so.
                None => SLEEP_UNKNOWN,
            };
            if asks.load(Ordering::Relaxed) != ask {
                return;
            }
            // A failed ask does not forget what logind said before.
            let _ = sleep.try_update(Ordering::Relaxed, Ordering::Relaxed, |was| {
                (answer != SLEEP_UNKNOWN || was == SLEEP_ASKING).then_some(answer)
            });
        });
    }

    /// `ask_sleep`, unless it was asked before.
    pub(super) fn ask_sleep_once(&self) {
        if self.sleep_asks.load(Ordering::Relaxed) == 0 {
            self.ask_sleep();
        }
    }

    /// Puts the machine to sleep, off the interface thread. If it cannot
    /// (this machine's configuration can forbid sleep), a notice says so.
    /// Where it is known not to sleep, the TV goes off instead.
    pub(super) fn suspend(&self) {
        if self.timer_ends() == sleep::Ends::TvOff {
            return crate::tv::ask(crate::tv::Ask::TurnOff(None));
        }
        let events = self.events.clone();
        std::thread::spawn(move || {
            if let Err(error) = power::sleep() {
                eprintln!("molcajete: could not sleep: {error}");
                let _ = events.unbounded_send(Event::SleepFailed(sleep_failure(&error)));
            }
        });
    }
}

/// Why sleep did not happen, in words for the TV.
fn sleep_failure(error: &str) -> String {
    let lower = error.to_lowercase();
    if ["not supported", "disabled", "denied", "not allowed", "inhibit"].iter().any(|word| lower.contains(word)) {
        "This machine's settings don't allow it".into()
    } else {
        error.to_string()
    }
}

/// One step of the volume from `volume`, landing on a multiple of the step.
fn step_volume(volume: f32, step: i32) -> f32 {
    (((volume + VOLUME_STEP * step as f32) / VOLUME_STEP).round() * VOLUME_STEP).clamp(0., 1.)
}

/// The volume one press of `step` gives, or `None` at either end, where it
/// changes nothing, as on the Settings page's slider. Up at the top still
/// counts when muted: turning it up unmutes.
pub(super) fn next_volume(volume: f32, muted: bool, step: i32) -> Option<f32> {
    // Set above 100 elsewhere: up is already at the top (and keeps it).
    if step > 0 && volume >= 1. {
        return muted.then_some(volume);
    }
    let to = step_volume(volume, step);
    (to != volume || (step > 0 && muted)).then_some(to)
}

/// Makes the output `step` along from the default one (going round) the
/// default, and returns its id; none when there are no outputs.
fn switch_output(outputs: &mut [audio::Output], step: i32) -> Option<u32> {
    if outputs.is_empty() {
        return None;
    }
    let count = outputs.len() as i32;
    let current = outputs.iter().position(|output| output.default).unwrap_or(0) as i32;
    let next = (current + step).rem_euclid(count) as usize;
    for (index, output) in outputs.iter_mut().enumerate() {
        output.default = index == next;
    }
    Some(outputs[next].id)
}

/// A thin track, filled as far as `value` (0 to 1).
pub(super) fn meter(value: f32, hue: u32, focused: bool, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    div()
        .w(u(220.))
        .h(u(12.))
        .rounded(u(6.))
        .bg(rgb(TEXT).opacity(0.14))
        .overflow_hidden()
        .child(div().h_full().w(u(220. * value.clamp(0., 1.))).rounded(u(6.)).bg(rgb(hue).opacity(if focused { 0.95 } else { 0.6 })))
}

/// An on/off switch: a thin ring with a dot that sits right when on.
fn switch(on: bool, hue: u32, k: f32) -> Div {
    let u = |x: f32| px(x * k);
    let tone = if on { rgb(hue) } else { rgb(TEXT).opacity(0.4) };
    div()
        .relative()
        .w(u(72.))
        .h(u(40.))
        .rounded(u(20.))
        .border_2()
        .border_color(tone)
        .child(div().absolute().top(u(7.)).left(u(if on { 38. } else { 8. })).size(u(22.)).rounded_full().bg(tone))
}

/// Black fading to clear over the rows' edge, from the side at `angle`.
fn fade(angle: f32, k: f32) -> Div {
    let black = hsla(0., 0., 0., 1.);
    div()
        .absolute()
        .left_0()
        .w_full()
        .h(px(FADE * k))
        .bg(linear_gradient(angle, linear_color_stop(black, 0.), linear_color_stop(black.opacity(0.), 1.)))
}

/// How tall rows of `heights` are together, with `ROW_GAP` between.
fn rows_tall(heights: &[f32]) -> f32 {
    heights.iter().sum::<f32>() + ROW_GAP * heights.len().saturating_sub(1) as f32
}

/// How many rows are out of sight below, scrolled `scroll` down.
fn rows_below(scroll: f32, heights: &[f32]) -> usize {
    if scroll + ROWS_HEIGHT >= rows_tall(heights) {
        return 0;
    }
    let mut top = -scroll;
    let middles = heights.iter().map(|height| {
        let middle = top + height / 2.;
        top += height + ROW_GAP;
        middle
    });
    middles.filter(|middle| *middle > ROWS_HEIGHT - FADE / 2.).count()
}

/// How far to scroll rows `heights` tall (with `ROW_GAP` between), from
/// `scroll`, so the one `at` is all in view: as little as that takes.
fn scroll_to(scroll: f32, heights: &[f32], at: usize) -> f32 {
    let total = rows_tall(heights);
    let top: f32 = heights.iter().take(at).map(|height| height + ROW_GAP).sum();
    let bottom = top + heights.get(at).copied().unwrap_or(0.);
    let most = (total - ROWS_HEIGHT).max(0.);
    let scroll = scroll.clamp(0., most);
    // Clear of the fade at either edge, unless it is the last there.
    let to = if top - FADE < scroll {
        top - FADE
    } else if bottom + FADE > scroll + ROWS_HEIGHT {
        bottom + FADE - ROWS_HEIGHT
    } else {
        scroll
    };
    to.clamp(0., most)
}

/// Sets the latest level wanted (`set`) until the panel closes.
pub(super) fn volume_loop<T>(wanted: Arc<Mutex<Option<T>>>, alive: Arc<AtomicBool>, set: impl Fn(T)) {
    loop {
        let next = wanted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        match next {
            Some(volume) => set(volume),
            // Only once nothing is left to set: a change made just before
            // closing still lands.
            None if !alive.load(Ordering::Relaxed) => return,
            None => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}


/// Mutes or unmutes `of` on a thread of its own. Sound that went elsewhere
/// meanwhile, or a change that failed, is read again at once.
fn mute_later(events: UnboundedSender<Event>, panel: Arc<AtomicBool>, of: Option<u32>, muted: bool) {
    std::thread::spawn(move || {
        if audio::set_mute(of, muted).is_err() {
            let _ = events.unbounded_send(Event::QuickAudio(panel, audio::read_all()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_update_waits_for_the_panel_only_while_it_is_in_use() {
        // Closed: nothing to wait for.
        assert!(!holds_restart(false, Duration::ZERO));
        // Open and just used: the restart waits.
        assert!(holds_restart(true, Duration::from_secs(5)));
        assert!(holds_restart(true, LEFT_OPEN - Duration::from_secs(1)));
        // Left open on an idle TV: it does not.
        assert!(!holds_restart(true, LEFT_OPEN));
        assert!(!holds_restart(true, Duration::from_secs(3 * 24 * 3600)));
    }

    #[test]
    fn why_sleep_failed() {
        assert_eq!(sleep_failure("Call to Suspend failed: Sleep verb \"suspend\" not supported"), "This machine's settings don't allow it");
        assert_eq!(sleep_failure("Call to Suspend failed: Access denied"), "This machine's settings don't allow it");
        assert_eq!(sleep_failure("systemctl: No such file or directory (os error 2)"), "systemctl: No such file or directory (os error 2)");
    }

    #[test]
    fn volume_steps_by_five_within_range() {
        assert!((step_volume(0.42, 1) - 0.45).abs() < 1e-6);
        assert!((step_volume(0.45, -1) - 0.40).abs() < 1e-6);
        assert_eq!(step_volume(0.98, 1), 1.);
        assert_eq!(step_volume(0.02, -1), 0.);
    }

    #[test]
    fn the_ends_change_nothing() {
        assert_eq!(next_volume(1., false, 1), None);
        assert_eq!(next_volume(0., false, -1), None);
        assert_eq!(next_volume(0., true, -1), None);
        // Up at the top while muted unmutes.
        assert_eq!(next_volume(1., true, 1), Some(1.));
        assert_eq!(next_volume(0.5, false, 1), Some(0.55));
        // Above 100 (set elsewhere): up stays put, down comes back to 100.
        assert_eq!(next_volume(1.2, false, 1), None);
        assert_eq!(next_volume(1.2, true, 1), Some(1.2));
        assert_eq!(next_volume(1.2, false, -1), Some(1.));
    }

    #[test]
    fn rows_scroll_only_as_far_as_the_focused_one_needs() {
        // Seven short rows fit: nothing scrolls.
        let short = [84.; 7];
        assert_eq!(scroll_to(0., &short, 6), 0.);
        // Ten rows, two of them taller.
        let heights = [84., 84., 84., 112., 112., 84., 112., 84., 84., 84.];
        let total: f32 = heights.iter().sum::<f32>() + ROW_GAP * 9.;
        // Going down to the last one brings its bottom to the bottom.
        assert_eq!(scroll_to(0., &heights, 9), total - ROWS_HEIGHT);
        // What is out of sight is counted: 684 is six of them and a bit.
        assert_eq!((rows_below(0., &heights), rows_below(total - ROWS_HEIGHT, &heights)), (4, 0));
        assert_eq!(rows_below(0., &short), 0);
        // Coming back up a row still in view moves nothing.
        assert_eq!(scroll_to(total - ROWS_HEIGHT, &heights, 8), total - ROWS_HEIGHT);
        // The first row brings the top back.
        assert_eq!(scroll_to(total - ROWS_HEIGHT, &heights, 0), 0.);
        // A scroll left from more rows than there are now comes back.
        assert_eq!(scroll_to(500., &short, 0), 0.);
        assert_eq!(scroll_to(0., &[], 0), 0.);
    }

    #[test]
    fn outputs_go_round() {
        let output = |id, default| audio::Output { id, name: format!("out {id}"), default };
        let mut outputs = vec![output(79, true), output(81, false), output(90, false)];
        assert_eq!(switch_output(&mut outputs, 1), Some(81));
        assert!(outputs[1].default && !outputs[0].default);
        assert_eq!(switch_output(&mut outputs, -1), Some(79));
        assert_eq!(switch_output(&mut outputs, -1), Some(90));
        assert_eq!(switch_output(&mut [], 1), None);
        assert_eq!(outputs.iter().filter(|output| output.default).count(), 1);
    }
}
