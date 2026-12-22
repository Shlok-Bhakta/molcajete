//! Game controllers. GPUI only knows keyboards and pointers, so a thread reads
//! pads through gilrs (evdev underneath) and sends the same moves the arrow
//! keys make.
//!
//! Every other program reads the same pads at the same time. Steam acts on
//! them even from behind: a press on the home screen would also move Big
//! Picture, and the A that brings a game forward would reach the game too.
//! So while the home screen is in front, the pads are grabbed (EVIOCGRAB) and
//! their presses come only here.
//!
//! While the web browser is in front, the same thread also drives a pointer
//! (pointer.rs): the left stick moves it, A clicks, the right stick scrolls,
//! and B, LB, RB and Y go to the home screen as browser keys.
//!
//! Select + B makes the controller that pointer over anything on screen (a
//! game, Big Picture, an app whose setup only takes a mouse), until Select +
//! B or the home button again. The pads are grabbed for it as they are for
//! the home screen, and only a pad already grabbed moves or clicks it, so A
//! and B click there and reach nothing else.
//!
//! Select held over an app grabs its pad at once, so the second half of a
//! Select chord reaches only the home screen. A grab hides every change from
//! the apps behind, so as it ends they are shown what they missed
//! (`catch_up`).

use std::{
    collections::{HashMap, HashSet},
    os::fd::RawFd,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs, LinuxGamepadExt};

use crate::{
    away::{self, Away},
    home::sleep::since_boot,
    pointer::{self, Browse, Click, Pointer},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Nav {
    Left,
    Right,
    Up,
    Down,
    Select,
    Back,
    /// Select and Start held together: back to the home screen from
    /// anywhere, Steam included, leaving whatever was open running.
    Home,
    /// The controller's home button. Steam owns it while Steam is in front;
    /// everywhere else it means home.
    HomeButton,
    /// X (the left face button): close the focused tile's app, from the home
    /// screen only.
    Secondary,
    /// Select + Y: open or close the on-screen keyboard.
    Keyboard,
    /// Select + B: the controller becomes a mouse over anything on screen,
    /// or stops being one.
    Mouse,
    /// Select + the home button: quick settings, over anything on screen.
    Quick,
    /// Select + up or down on the d-pad: the volume, over anything too.
    Volume { up: bool },
    /// A pad went away: the mouse ends. Sent in order after any Select + B
    /// still on its way, so one handled late cannot turn it back on.
    MouseOff,
    /// A controller in use went away and has not come back (away.rs).
    PadGone,
    /// Anything at all pressed while the screen rests: it wakes, no more.
    Wake,
    /// Start (the menu button) pressed and let go on its own: search.
    Search,
    /// Y (the top face button) alone: the details page of the focused show
    /// or movie.
    Details,
    /// The shoulder buttons, LB and RB (`on`): a bigger step back or on. The
    /// section, tab or season before or after, or several tiles at once.
    Jump { on: bool },
}

impl Nav {
    /// One that means something over a game too.
    fn anywhere(self) -> bool {
        matches!(self, Nav::Home | Nav::HomeButton | Nav::Keyboard | Nav::Mouse | Nav::MouseOff | Nav::PadGone | Nav::Wake | Nav::Quick | Nav::Volume { .. })
    }
}

/// What the made-up pad is called.
const PREVIEW_NAME: &str = "8BitDo Ultimate 2C Wireless Controller";

/// Which pad an event came from: a real one, or the made-up one a test copy
/// can be driven with (`MOLCAJETE_PREVIEW_PAD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum PadId {
    Real(GamepadId),
    Preview,
}

/// When a controller button that maps to no move was last pressed (a
/// trigger, a stick click): the sleep timer's last minute counts those
/// too, though they reach no screen of the home screen's (`Home::sleep_tick`).
static LAST_PRESS: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Set while the screen rests for want of anyone there (home/rest.rs): the
/// next press or push of a stick wakes it, and is nobody else's.
pub static RESTING: AtomicBool = AtomicBool::new(false);

/// When any controller was last used, in milliseconds after `EPOCH`; 0 never.
static LAST_USED: AtomicU64 = AtomicU64::new(0);
static EPOCH: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);

/// When a button of any controller was last pressed or a stick pushed over,
/// whoever it was for.
pub fn last_used() -> Option<Instant> {
    let at = LAST_USED.load(Ordering::Relaxed);
    (at > 0).then(|| *EPOCH + Duration::from_millis(at))
}

pub fn last_press() -> Option<Instant> {
    *LAST_PRESS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What a pad did: the part of gilrs' events this file uses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ev {
    Pressed(Button),
    Released(Button),
    Axis(Axis, f32),
    Connected,
    Disconnected,
}

impl Ev {
    fn from_gilrs(event: EventType) -> Option<Ev> {
        Some(match event {
            EventType::ButtonPressed(button, _) => Ev::Pressed(button),
            EventType::ButtonReleased(button, _) => Ev::Released(button),
            EventType::AxisChanged(axis, value, _) => Ev::Axis(axis, value),
            EventType::Connected => Ev::Connected,
            EventType::Disconnected => Ev::Disconnected,
            _ => return None,
        })
    }

    /// One line of the made-up pad's script: `press South`, `release South`,
    /// `axis LeftStickX 0.7` (gilrs' names; up is positive) or `disconnect`.
    fn parse(line: &str) -> Option<Ev> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let button = |name: &str| {
            Some(match name {
                "South" => Button::South,
                "East" => Button::East,
                "North" => Button::North,
                "West" => Button::West,
                "LeftTrigger" => Button::LeftTrigger,
                "RightTrigger" => Button::RightTrigger,
                "Select" => Button::Select,
                "Start" => Button::Start,
                "Mode" => Button::Mode,
                "DPadUp" => Button::DPadUp,
                "DPadDown" => Button::DPadDown,
                "DPadLeft" => Button::DPadLeft,
                "DPadRight" => Button::DPadRight,
                _ => return None,
            })
        };
        match words.as_slice() {
            ["disconnect"] => Some(Ev::Disconnected),
            ["press", name] => button(name).map(Ev::Pressed),
            ["release", name] => button(name).map(Ev::Released),
            ["axis", name, value] => {
                let axis = match *name {
                    "LeftStickX" => Axis::LeftStickX,
                    "LeftStickY" => Axis::LeftStickY,
                    "RightStickX" => Axis::RightStickX,
                    "RightStickY" => Axis::RightStickY,
                    _ => return None,
                };
                Some(Ev::Axis(axis, value.parse().ok()?))
            }
            _ => None,
        }
    }
}

/// For tests in a hidden session: a made-up pad, driven by lines written to
/// the named pipe in `MOLCAJETE_PREVIEW_PAD` (see `Ev::parse`). Only in a
/// test copy, which then reads no real pads at all, so neither the real
/// session nor anyone else testing on the machine is touched. A copy that
/// plays real videos (`MOLCAJETE_NO_CONTROLLERS` without the dry switch)
/// can have one too: presses reach it while mpv is in front.
fn preview_pad() -> Option<std::sync::mpsc::Receiver<Ev>> {
    let path = std::env::var_os("MOLCAJETE_PREVIEW_PAD").filter(|_| crate::test_copy())?;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("preview pad".into())
        .spawn(move || {
            use std::io::BufRead;
            // Opened again after each writer closes it, like virtual-pad.py.
            while let Ok(file) = std::fs::File::open(&path) {
                for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
                    match Ev::parse(&line) {
                        Some(event) => {
                            if send.send(event).is_err() {
                                return;
                            }
                        }
                        None => eprintln!("molcajete: preview pad: what is {line:?}?"),
                    }
                }
            }
        })
        .ok()?;
    Some(receive)
}

/// The next event from the real pads or the made-up one, waiting at most
/// `wait`, with the kernel's code of a button pressed or let go of.
fn next_event(gilrs: Option<&mut Gilrs>, preview: Option<&std::sync::mpsc::Receiver<Ev>>, wait: Duration) -> Option<(PadId, Ev, Option<u16>, SystemTime)> {
    if let Some(preview) = preview {
        return preview.recv_timeout(wait).ok().map(|event| (PadId::Preview, event, None, SystemTime::now()));
    }
    let event = gilrs?.next_event_blocking(Some(wait))?;
    // gilrs's code is the event's type over its code; 1 is a key.
    let key = match event.event {
        EventType::ButtonPressed(_, code) | EventType::ButtonReleased(_, code) if code.into_u32() >> 16 == 1 => Some(code.into_u32() as u16),
        _ => None,
    };
    Some((PadId::Real(event.id), Ev::from_gilrs(event.event)?, key, event.time))
}

/// Pads that say they connected this soon after gilrs started are the ones
/// that were already there.
const PADS_SETTLING: Duration = Duration::from_secs(20);

/// Whether a pad that just connected is a controller someone turned on: one
/// of the real ones in the kernel's list, which leaves out what programs
/// make (Steam's mirrors of a real pad, the phone pads, test pads) but
/// keeps Bluetooth ones (controllers.rs).
fn someone_arrived(name: &str) -> bool {
    let name = crate::settings::controllers::tidy(name);
    crate::settings::controllers::read().iter().any(|pad| pad.name == name)
}

/// A controller back this soon after it went is its receiver resetting (seen
/// four times in as many minutes just after the TV was turned off, each one
/// turning it on again), not someone turning it on. Someone who does turn
/// one off and on this quickly still has their first press.
const BACK_AGAIN: Duration = Duration::from_secs(10);

/// Whether a pad called `name`, connecting `now`, was here a moment ago.
fn back_again(gone: &HashMap<String, Instant>, name: &str, now: Instant) -> bool {
    gone.get(name).is_some_and(|at| now.duration_since(*at) < BACK_AGAIN)
}

/// A pad gone while the keyboard had the pads turns the mouse off again as
/// they come back only if it went this recently: a Select + B already on its
/// way then, not one pressed on another pad well after.
const IN_FLIGHT: Duration = Duration::from_millis(500);

/// How often the grab on the pads is brought in line with what is in front.
const HOLD_EVERY: Duration = Duration::from_millis(60);
/// For this long after a pad's last event its thread wakes every 30 ms (a
/// press may have opened the keyboard); after that, every `IDLE_WAIT`.
const LIVELY_FOR: Duration = Duration::from_secs(2);
const IDLE_WAIT: Duration = Duration::from_millis(200);

/// How far a stick has to tilt before it counts as a direction.
const TILT: f32 = 0.6;
/// A held direction starts repeating after this long...
const REPEAT_DELAY: Duration = Duration::from_millis(380);
/// ...then repeats this often...
const REPEAT: Duration = Duration::from_millis(150);
/// ...and this often once it has been held this long.
const FAST_AFTER: Duration = Duration::from_millis(1500);
const REPEAT_FAST: Duration = Duration::from_millis(70);

/// The choice after `at` of `count`, one step forward or back: a fresh
/// press goes round from the last to the first, a held direction stops at
/// the end (as the home screen's shelves do), so holding never spins.
pub fn cycle(at: usize, count: usize, forward: bool, held: bool) -> usize {
    if count == 0 {
        return 0;
    }
    let last = count - 1;
    match (forward, held) {
        (true, _) if at < last => at + 1,
        (true, false) => 0,
        (false, _) if at > 0 => at - 1,
        (false, false) => last,
        (_, true) => at.min(last),
    }
}

/// The wait before the next repeat of something held for `held` so far.
pub fn repeat_gap(held: Duration) -> Duration {
    if held >= FAST_AFTER { REPEAT_FAST } else { REPEAT }
}

/// A direction (or button) being held down, and when it next repeats.
/// Shared with the on-screen keyboard's own controller reading.
#[derive(Clone, Copy, Debug)]
pub struct Held<T> {
    pub what: T,
    since: Instant,
    due: Instant,
}

impl<T: Copy> Held<T> {
    /// Pressed at `now`: the press itself has already been sent.
    pub fn new(what: T, now: Instant) -> Self {
        Held { what, since: now, due: now + REPEAT_DELAY }
    }

    /// Returns what to send again if a repeat is due at `now`.
    pub fn repeat(&mut self, now: Instant) -> Option<T> {
        if now < self.due {
            return None;
        }
        // Counted from when it was due, so a slightly late wake-up does not
        // stretch the rhythm; but never more than one repeat behind.
        let next = self.due + repeat_gap(self.due - self.since);
        self.due = if next > now { next } else { now + repeat_gap(now - self.since) };
        Some(self.what)
    }

    /// How long until the next repeat is due, from `now`.
    pub fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }
}

/// What one controller is doing. Kept from the events themselves, one per
/// controller: several pads are connected at once, and gilrs' own cached state
/// can be an event behind, which left a released stick looking held.
#[derive(Default)]
struct Pad {
    x: f32,
    y: f32,
    /// The right stick, which scrolls in the browser.
    rx: f32,
    ry: f32,
    /// Direction the left stick is held in.
    stick: Option<Held<Nav>>,
    /// D-pad direction held down; the latest pressed wins.
    dpad: Option<Held<Nav>>,
    select: bool,
    start: bool,
    /// Start went down with Select up, and Select has not gone down since:
    /// letting go of it then means search, not half of Select + Start.
    start_alone: bool,
    /// Buttons down right now. The grab only changes while none are, so no
    /// program sees a press without its release.
    down: HashSet<Button>,
    /// When the last button went down. A release that never arrived must
    /// not keep the pad from changing hands for good.
    pressed_at: Option<Instant>,
}

impl Pad {
    fn tilt(&self) -> Option<Nav> {
        if self.x.abs() >= self.y.abs() {
            (self.x.abs() > TILT).then_some(if self.x > 0.0 { Nav::Right } else { Nav::Left })
        } else {
            (self.y.abs() > TILT).then_some(if self.y > 0.0 { Nav::Up } else { Nav::Down })
        }
    }

    fn holds(&mut self) -> impl Iterator<Item = &mut Held<Nav>> {
        self.stick.iter_mut().chain(self.dpad.iter_mut())
    }
}

/// A pad this thread holds exclusively: the file it holds it through, and
/// what the apps behind last saw of it.
struct Hold {
    fd: RawFd,
    shown: Shown,
}

/// Grabs the pads while `own` is set and lets go of them otherwise. A pad only
/// changes hands with no button down, so the A that starts a game is not
/// also seen by the game, and Start held to come home is let go of in the
/// game too. The keyboard takes the pads at once. Returns the pads grabbed
/// just now.
fn hold_pads(
    gilrs: &Gilrs,
    pads: &HashMap<PadId, Pad>,
    held: &mut HashMap<GamepadId, Hold>,
    echoes: &mut Vec<Echo>,
    own: bool,
    keyboard_open: bool,
) -> Vec<GamepadId> {
    let mut taken = Vec::new();
    // Read only when a pad is to be grabbed: most of the time every pad is
    // already where it should be, and this runs every `HOLD_EVERY`. New
    // files are marked close-on-exec as pads come, not here.
    let mut files = None;
    for (id, gamepad) in gilrs.gamepads() {
        let idle = pads
            .get(&PadId::Real(id))
            .is_none_or(|pad| pad.down.is_empty() || pad.pressed_at.is_some_and(|at| at.elapsed() > Duration::from_secs(5)));
        match held.contains_key(&id) {
            true if keyboard_open || (!own && idle) => let_go(gamepad.devpath(), held, id, None, echoes),
            // While the keyboard still has its own file open on this pad,
            // there are two and gilrs's cannot be told apart: wait.
            false if own && !keyboard_open && idle && take(gamepad.devpath(), files.get_or_insert_with(pad_files), held, id) => taken.push(id),
            _ => {}
        }
    }
    taken
}

/// Grabs pad `id` through gilrs's file on it, the one this process has open
/// at `path` in `files`.
fn take(path: &std::path::Path, files: &HashMap<std::path::PathBuf, Vec<RawFd>>, held: &mut HashMap<GamepadId, Hold>, id: GamepadId) -> bool {
    let Some(fd) = files.get(path).filter(|fds| fds.len() == 1).map(|fds| fds[0]) else { return false };
    if !set_grab(fd, true) {
        return false;
    }
    // Read once the grab is in: a change just before it reached the apps
    // too, and one just after is caught up with as the grab ends.
    held.insert(id, Hold { fd, shown: shown(path) });
    true
}

/// A button change written to a pad as it was let go of: the pad, the key,
/// its value, and the span of the write, to the microsecond the kernel
/// stamps events with. gilrs reads these back too, and they are the app's,
/// not presses of the home screen's: only an event stamped within the span
/// is one, never a real one queued before it or pressed after.
type Echo = (GamepadId, u16, i32, SystemTime, SystemTime);

/// `time` to the microsecond, down or up.
fn micros(time: SystemTime, up: bool) -> SystemTime {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let mut micros = since.as_micros();
    if up && !since.subsec_nanos().is_multiple_of(1000) {
        micros += 1;
    }
    SystemTime::UNIX_EPOCH + Duration::from_micros(micros as u64)
}

/// Lets go of pad `id`, and shows the apps behind what they missed while it
/// was held (`catch_up`), with `pass`, a button pressed meanwhile that is
/// theirs. The button changes written go on `echoes`.
fn let_go(path: &std::path::Path, held: &mut HashMap<GamepadId, Hold>, id: GamepadId, pass: Option<u16>, echoes: &mut Vec<Echo>) {
    let Some(hold) = held.remove(&id) else { return };
    set_grab(hold.fd, false);
    let now = shown(path);
    let events = catch_up(&hold.shown, &now, pass);
    if events.is_empty() {
        return;
    }
    let mut from = SystemTime::now();
    if let Err(error) = evdev::raw_stream::RawDevice::open(path).and_then(|mut device| {
        from = micros(SystemTime::now(), false);
        device.send_events(&events)
    }) {
        eprintln!("molcajete: could not catch {} up: {error}", path.display());
        return;
    }
    let to = micros(SystemTime::now(), true);
    echoes.extend(events.iter().filter(|event| event.event_type().0 == 1).map(|event| (id, event.code(), event.value(), from, to)));
}

/// A pad's buttons down and axes, as the apps reading it see them.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
    keys: Vec<u16>,
    /// Each axis: its code, value, and fuzz (changes the kernel smooths).
    axes: Vec<(u16, i32, i32)>,
}

/// Pad `path` as it is now. What cannot be read is nothing down.
fn shown(path: &std::path::Path) -> Shown {
    let Ok(device) = evdev::raw_stream::RawDevice::open(path) else { return Shown::default() };
    Shown {
        keys: device.get_key_state().map(|keys| keys.iter().map(|key| key.code()).collect()).unwrap_or_default(),
        axes: device
            .get_absinfo()
            .map(|axes| axes.map(|(axis, info)| (axis.0, info.value(), info.fuzz())).collect())
            .unwrap_or_default(),
    }
}

/// What to write to a pad just let go of, so the apps behind it, which saw
/// it as `then` when the grab began, see it as it is `now`. The kernel
/// passes on only changes from what it last had, which is `now`: a button
/// let go of meanwhile is pressed again and let go of, an axis that moved
/// goes aside and back. `pass`, pressed meanwhile, is let go of and pressed
/// if it is still down, or pressed and let go of if it is up again. Other
/// buttons pressed meanwhile (the B, Y or Start of a Select chord) stay
/// hidden.
fn catch_up(then: &Shown, now: &Shown, pass: Option<u16>) -> Vec<evdev::InputEvent> {
    const SYN: u16 = 0;
    const KEY: u16 = 1;
    const ABS: u16 = 3;
    let mut events = Vec::new();
    let mut send = |kind, code, value| events.extend([evdev::InputEvent::new(kind, code, value), evdev::InputEvent::new(SYN, 0, 0)]);
    for &key in then.keys.iter().filter(|key| !now.keys.contains(key)) {
        send(KEY, key, 1);
        send(KEY, key, 0);
    }
    if let Some(key) = pass.filter(|key| !then.keys.contains(key)) {
        let down = i32::from(now.keys.contains(&key));
        send(KEY, key, 1 - down);
        send(KEY, key, down);
    }
    for &(axis, value, fuzz) in &now.axes {
        if then.axes.iter().any(|&(was, before, _)| was == axis && before != value) {
            // Far enough that the kernel's smoothing passes it whole.
            let aside = 2 * fuzz.max(0) + 1;
            send(ABS, axis, value.saturating_sub(aside));
            send(ABS, axis, value);
        }
    }
    events
}

/// The files this process has open on input devices, by device path. A pad's
/// one file is gilrs's own: grabbing that one leaves gilrs reading it.
///
/// gilrs opens them without close-on-exec, so every app started from here
/// would get a copy, and a grab lives as long as any copy: an app started
/// while the home screen holds a pad would keep it held after the home
/// screen quits. They are marked close-on-exec here, when gilrs starts and
/// whenever a pad comes or goes, well before any launch.
fn pad_files() -> HashMap<std::path::PathBuf, Vec<RawFd>> {
    let mut files: HashMap<_, Vec<RawFd>> = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else { return files };
    for entry in entries.flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else { continue };
        if !target.starts_with("/dev/input/") {
            continue;
        }
        let Some(fd) = entry.file_name().to_str().and_then(|name| name.parse::<RawFd>().ok()) else { continue };
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 && flags & libc::FD_CLOEXEC == 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
        // gilrs also opens a write-only file for rumble on pads that have
        // it. Nothing is read through that one.
        let write_only = unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_ACCMODE == libc::O_WRONLY;
        if !write_only {
            files.entry(target).or_default().push(fd);
        }
    }
    files
}

fn set_grab(fd: RawFd, on: bool) -> bool {
    // EVIOCGRAB, _IOW('E', 0x90, int).
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
    unsafe { libc::ioctl(fd, EVIOCGRAB as _, libc::c_int::from(on)) == 0 }
}

fn dpad(button: Button) -> Option<Nav> {
    match button {
        Button::DPadLeft => Some(Nav::Left),
        Button::DPadRight => Some(Nav::Right),
        Button::DPadUp => Some(Nav::Up),
        Button::DPadDown => Some(Nav::Down),
        _ => None,
    }
}

/// What a direction does with Select held: up and down are the volume. The
/// d-pad alone; the stick is the game's.
fn with_select(nav: Nav, select: bool) -> Nav {
    match nav {
        Nav::Up if select => Nav::Volume { up: true },
        Nav::Down if select => Nav::Volume { up: false },
        nav => nav,
    }
}

/// Whether `button` with Select held is the home screen's (a chord) over an
/// app, and not the app's.
fn makes_chord(button: Button) -> bool {
    use Button::*;
    matches!(button, East | North | Start | Select | Mode | DPadUp | DPadDown)
}

/// The controllers, read on a thread of their own.
pub struct Controllers {
    /// Moves for the home screen and the video player, each with whether it
    /// is a held direction repeating (true) or a fresh press (false): lists
    /// wrap around on a fresh press only.
    pub nav: UnboundedReceiver<(Nav, bool)>,
    /// The pointer and the browser keys, while `browser` is set.
    pub browse: UnboundedReceiver<Browse>,
}

/// `keyboard_open` is set while the on-screen keyboard has the controllers
/// grabbed; their events then go to the keyboard instead of here.
/// `own` is set while the home screen is in front: the pads are then grabbed,
/// so their presses reach nothing else.
/// `browser` is set while the web browser or Discord is in front: the pads
/// then also drive a pointer.
/// `mouse` is set while the controller is a mouse everywhere (Select + B):
/// the pads then drive the pointer and are grabbed for it. A pad that goes
/// away sends `Nav::MouseOff`.
pub fn controllers(keyboard_open: Arc<AtomicBool>, own: Arc<AtomicBool>, browser: Arc<AtomicBool>, mouse: Arc<AtomicBool>) -> Controllers {
    let (send, nav) = unbounded();
    let (send_browse, browse) = unbounded();
    // Test copies (screenshots in a hidden session) must not react to the
    // controllers of the real session.
    let preview = preview_pad();
    if std::env::var_os("MOLCAJETE_NO_CONTROLLERS").is_some() && preview.is_none() {
        std::mem::forget(send);
        std::mem::forget(send_browse);
        return Controllers { nav, browse };
    }
    // Out of threads (or memory): carry on without it rather than take the
    // home screen down: no controllers are read, but a keyboard still works.
    if let Err(error) = std::thread::Builder::new()
        .name("controllers".into())
        .spawn(move || read_pads(send, send_browse, keyboard_open, own, browser, mouse, preview))
    {
        eprintln!("molcajete: could not start the controller thread: {error}");
    }
    Controllers { nav, browse }
}

/// The stick pushed furthest over, of all the pads' sticks given.
fn furthest(sticks: impl Iterator<Item = (f32, f32)>) -> (f32, f32) {
    sticks.fold((0., 0.), |best, (x, y)| if x * x + y * y > best.0 * best.0 + best.1 * best.1 { (x, y) } else { best })
}

/// The mouse buttons pad `gone`, just disconnected, was holding down; nobody
/// is now.
fn let_go_for<Id: PartialEq>(pressed_by: &mut Vec<(Id, Click)>, gone: Id) -> Vec<Click> {
    pressed_by.extract_if(.., |(id, _)| *id == gone).map(|(_, click)| click).collect()
}

/// What a button does to the browser while the pointer is in use. A is the
/// left mouse button and X the right, each held as long as the button is (so
/// dragging works); the rest are presses. Y with Select held is the
/// keyboard, not the bars, and B the mouse (Select + B), not back; X with
/// it is Steam's keyboard, and only its letting go counts.
fn browse_button(button: Button, down: bool, select: bool) -> Option<Result<Click, Browse>> {
    match (button, down) {
        (Button::South, _) => Some(Ok(Click::Left)),
        (Button::West, _) if !(down && select) => Some(Ok(Click::Right)),
        (Button::East, true) if !select => Some(Err(Browse::Back)),
        (Button::LeftTrigger, true) => Some(Err(Browse::Tab { next: false })),
        (Button::RightTrigger, true) => Some(Err(Browse::Tab { next: true })),
        (Button::North, true) if !select => Some(Err(Browse::Bars)),
        _ => None,
    }
}

/// The mouse button a controller button is while the controller is a mouse
/// everywhere (Select + B): A the left, B the right, each held as long as
/// the button is. Nothing else clicks. B pressed with Select held is the
/// mouse going off, not a click; a release always lets go.
fn mouse_button(button: Button, down: bool, select: bool) -> Option<Click> {
    match button {
        Button::South => Some(Click::Left),
        Button::East if !(down && select) => Some(Click::Right),
        _ => None,
    }
}

/// B pressed: back, or with Select held the mouse on or off (Select + B).
fn b_button(select: bool) -> Nav {
    if select { Nav::Mouse } else { Nav::Back }
}

/// Whether pad `id`'s presses reach only this thread: grabbed here (`held`),
/// or the made-up pad of a test copy, which nothing else reads.
fn grabbed_here(held: &HashMap<GamepadId, Hold>, id: PadId) -> bool {
    match id {
        PadId::Real(id) => held.contains_key(&id),
        PadId::Preview => true,
    }
}

/// Whether Select and Start are held on the pad at `path` now, read from the
/// device on a file of its own (so nothing queued on gilrs's is dropped).
/// What cannot be read is not held.
fn select_start_held(path: &std::path::Path) -> (bool, bool) {
    use evdev::{KeyCode, raw_stream::RawDevice};
    let keys = RawDevice::open(path).and_then(|device| device.get_key_state()).ok();
    let down = |code| keys.as_ref().is_some_and(|keys| keys.contains(code));
    (down(KeyCode::BTN_SELECT), down(KeyCode::BTN_START))
}

fn read_pads(
    send: UnboundedSender<(Nav, bool)>,
    browse: UnboundedSender<Browse>,
    keyboard_open: Arc<AtomicBool>,
    own: Arc<AtomicBool>,
    browser: Arc<AtomicBool>,
    mouse: Arc<AtomicBool>,
    preview: Option<std::sync::mpsc::Receiver<Ev>>,
) {
    // A test copy driven by a made-up pad reads no real ones.
    let mut gilrs = match preview {
        Some(_) => None,
        // Reading controllers can fail to start (udev not ready yet, say):
        // tried again, more slowly each time, rather than leaving the TV
        // without a controller until the next restart.
        None => {
            let mut wait = Duration::from_secs(1);
            loop {
                // No force feedback: nothing here rumbles, and gilrs runs a
                // thread for it that wakes 20 times a second for ever.
                match gilrs::GilrsBuilder::new().with_force_feedback(false).build() {
                    Ok(gilrs) => {
                        pad_files();
                        break Some(gilrs);
                    }
                    Err(error) => {
                        eprintln!("molcajete: controllers unavailable: {error}; trying again in {} s", wait.as_secs());
                        if send.is_closed() {
                            return;
                        }
                        std::thread::sleep(wait);
                        wait = (wait * 2).min(Duration::from_secs(60));
                    }
                }
            }
        }
    };
    let debug = std::env::var_os("MOLCAJETE_DEBUG").is_some();
    // From when gilrs started (it can take retries): see `PADS_SETTLING`.
    let pads_since = Instant::now();
    let mut pads: HashMap<PadId, Pad> = HashMap::new();
    let mut grabbed = false;
    // When a pad went away while the keyboard had the pads: a Select + B on
    // it, still on its way, must not leave the mouse on once they come back.
    let mut gone_with_keyboard: Option<Instant> = None;
    // When each controller, by name, last went away (`back_again`).
    let mut gone: HashMap<String, Instant> = HashMap::new();
    let mut away = Away::default();
    if preview.is_some() {
        away.came(PREVIEW_NAME, true);
    }
    // Pads this thread holds exclusively.
    let mut held: HashMap<GamepadId, Hold> = HashMap::new();
    // Button changes written to a pad as it was let go of, still to come
    // back through gilrs (`let_go`).
    let mut echoes: Vec<Echo> = Vec::new();
    let mut last_hold = Instant::now() - HOLD_EVERY;
    let mut pointer = Pointer::new();
    let mut pointing = false;
    // Whether the pointer is the mouse that works everywhere (Select + B).
    let mut mousing = false;
    // The pads holding the pointer's buttons down.
    let mut pressed_by: Vec<(PadId, Click)> = Vec::new();
    let mut logged_at = Instant::now();
    // When a pad last said anything: shortly after, the keyboard may open
    // (a press opens it) and its grab must follow at once.
    let mut last_event = Instant::now();

    loop {
        if let Some(name) = away.missed(Instant::now(), since_boot()) {
            away::set_last(crate::settings::controllers::tidy(&name));
            if send.unbounded_send((Nav::PadGone, false)).is_err() {
                return;
            }
        }
        // The pointer is in use while the browser (or Discord) is in front,
        // or anywhere while the controller is a mouse, and the keyboard does
        // not have the pads.
        let keyboard = keyboard_open.load(Ordering::Relaxed);
        let mouse_on = mouse.load(Ordering::Relaxed) && !keyboard;
        let want = (browser.load(Ordering::Relaxed) || mouse_on) && !keyboard;
        if (want, mouse_on) != (pointing, mousing) {
            // Nothing stays held from one use to the next (B is the right
            // button only as the mouse).
            pointer.stop();
            pressed_by.clear();
            (pointing, mousing) = (want, mouse_on);
            // The mouse takes the pads at once, not at the next look.
            if mousing {
                last_hold = Instant::now() - HOLD_EVERY;
            }
            if want {
                pointer.start();
                let _ = browse.unbounded_send(Browse::Cursor { x: pointer.x, y: pointer.y, pressed: false });
            }
            if debug {
                eprintln!("molcajete: pointer {}{}", if want { "on" } else { "off" }, if mouse_on { ", as the mouse" } else { "" });
            }
        }
        // Buttons released while the keyboard had the pads never reached us;
        // start from a clean state once they are back (before the mouse's
        // grab below reads what is still held).
        let now_grabbed = keyboard_open.load(Ordering::Relaxed);
        if grabbed && !now_grabbed {
            pads.clear();
            // After whatever turned the mouse on as the keyboard closed.
            if gone_with_keyboard.take().is_some_and(|at| at.elapsed() < IN_FLIGHT) && send.unbounded_send((Nav::MouseOff, false)).is_err() {
                return;
            }
        }
        grabbed = now_grabbed;
        // Checked a few times a second: the home screen coming forward or
        // stepping back, and the keyboard opening, take effect within that.
        if last_hold.elapsed() >= HOLD_EVERY {
            last_hold = Instant::now();
            if let Some(gilrs) = &gilrs {
                // The mouse keeps the pads as the home screen does, wherever.
                let own = own.load(Ordering::Relaxed) || mouse.load(Ordering::Relaxed);
                let taken = hold_pads(gilrs, &pads, &mut held, &mut echoes, own, keyboard_open.load(Ordering::Relaxed));
                // Select (and Start) still held from the keyboard's Select + B
                // that brought the mouse count, as grab.rs counts them when it
                // takes a pad: Select + B again ends the mouse, Select + Y
                // swaps back. Read from the device once the grab is in, so the
                // keyboard has let go and every later change comes here; not
                // from gilrs's state, which missed what the keyboard had.
                for id in taken.into_iter().filter(|_| mouse.load(Ordering::Relaxed)) {
                    let (select, start) = select_start_held(gilrs.gamepad(id).devpath());
                    let pad = pads.entry(PadId::Real(id)).or_default();
                    (pad.select, pad.start) = (select, start);
                }
            }
        }
        if grabbed {
            // The keyboard has the pads, and their presses are its own. gilrs
            // is still read, for pads plugged in or out meanwhile: it takes
            // in one such change each time it wakes for them, and changes
            // that pile up while it is not read are lost. A pad unplugged and
            // plugged in again with the keyboard open then never reached the
            // home screen again.
            if let Some((PadId::Real(id), event @ (Ev::Connected | Ev::Disconnected), ..)) =
                next_event(gilrs.as_mut(), preview.as_ref(), Duration::from_millis(30))
            {
                held.remove(&id);
                pad_files();
                let name = gilrs.as_ref().map(|gilrs| gilrs.gamepad(id).os_name().to_string()).unwrap_or_default();
                if event == Ev::Connected {
                    away.came(&name, someone_arrived(&name));
                } else {
                    away.went(&name, pads.get(&PadId::Real(id)).and_then(|pad| pad.pressed_at), Instant::now(), since_boot());
                    gone.insert(name, Instant::now());
                    gone_with_keyboard = Some(Instant::now());
                    if send.unbounded_send((Nav::MouseOff, false)).is_err() {
                        return;
                    }
                }
                if debug {
                    eprintln!("molcajete: pad {id:?} {event:?}, keyboard open");
                }
            }
            continue;
        }
        // Wake for the next repeat that is due, or every 30 ms to notice the
        // keyboard opening, for a while after any press. Idle, every
        // `IDLE_WAIT`: what else changes the grab (the home screen coming
        // forward or stepping back, the browser in front) can wait that long.
        let now = Instant::now();
        let steering = pointing && pads.values().any(|pad| pointer::tilted(pad.x, pad.y) || pointer::tilted(pad.rx, pad.ry));
        let lively = pointing || now.duration_since(last_event) < LIVELY_FOR;
        let wait = pads
            .values()
            .flat_map(|pad| pad.stick.iter().chain(&pad.dpad))
            .map(|held| held.wait(now))
            .fold(
                if steering {
                    pointer::TICK
                } else if lively {
                    Duration::from_millis(30)
                } else {
                    IDLE_WAIT
                },
                Duration::min,
            );
        if let Some((id, event, key, stamp)) = next_event(gilrs.as_mut(), preview.as_ref(), wait) {
            let now = Instant::now();
            last_event = now;
            // Select held over an app or game grabs the pad at once, so the
            // B, Y, Start, home button, up or down that makes it a chord (the
            // mouse, the keyboard, home, quick settings, the volume) reaches
            // only the home screen, not the game as well.
            // Anything else pressed with it, or a stick pushed, is the app's:
            // the pad is let go of, and the app shown what it missed. Best
            // effort: a chord button in the very same report as Select, or
            // within the moment the grab takes, still reaches the app.
            if let (PadId::Real(pad_id), Some(gilrs)) = (id, &gilrs) {
                // What was written as the pad was let go of comes back here
                // too: the app's, not a press of the home screen's.
                echoes.retain(|echo| echo.3.elapsed().is_ok_and(|age| age < Duration::from_millis(250)));
                let value = match event {
                    Ev::Pressed(_) => 1,
                    _ => 0,
                };
                if let Some(at) =
                    key.and_then(|key| echoes.iter().position(|echo| (echo.0, echo.1, echo.2) == (pad_id, key, value) && (echo.3..=echo.4).contains(&stamp)))
                {
                    echoes.remove(at);
                    continue;
                }
                let gamepad = gilrs.gamepad(pad_id);
                let path = gamepad.devpath();
                let keyboard = keyboard_open.load(Ordering::Relaxed);
                let theirs = held.contains_key(&pad_id) && !keyboard && !own.load(Ordering::Relaxed) && !mouse.load(Ordering::Relaxed);
                // Only a stick pushed over now: one already held over (walking)
                // goes on reporting small changes.
                let was = pads.get(&id).map_or(0., |pad| match event {
                    Ev::Axis(Axis::LeftStickX, _) => pad.x,
                    Ev::Axis(Axis::LeftStickY, _) => pad.y,
                    Ev::Axis(Axis::RightStickX, _) => pad.rx,
                    Ev::Axis(Axis::RightStickY, _) => pad.ry,
                    _ => 1.,
                });
                match event {
                    Ev::Pressed(Button::Select) if !held.contains_key(&pad_id) && !keyboard => {
                        take(path, &pad_files(), &mut held, pad_id);
                    }
                    Ev::Pressed(button) if theirs && !makes_chord(button) => {
                        let_go(path, &mut held, pad_id, key, &mut echoes);
                    }
                    // Select let go of: the pad is the app's again, whatever
                    // else is still held.
                    Ev::Released(Button::Select) if theirs => let_go(path, &mut held, pad_id, None, &mut echoes),
                    Ev::Axis(_, value) if theirs && value.abs() > TILT && was.abs() <= TILT => let_go(path, &mut held, pad_id, None, &mut echoes),
                    _ => {}
                }
            }
            let pad = pads.entry(id).or_default();
            match event {
                Ev::Pressed(button) => {
                    pad.down.insert(button);
                    pad.pressed_at = Some(now);
                    // Someone at a controller: an off TV comes on (tv.rs).
                    crate::tv::ask(crate::tv::Ask::Pad(false));
                }
                Ev::Released(button) => {
                    pad.down.remove(&button);
                    // The mouse takes a pad the moment it is let go of, not
                    // up to `HOLD_EVERY` later (`hold_pads`): until then its
                    // presses reach the app, and are not the mouse's. Select
                    // let go of over an app gives its pad back as quickly.
                    if pad.down.is_empty() {
                        last_hold = Instant::now() - HOLD_EVERY;
                    }
                }
                // A pad that comes back is a newly opened file, not grabbed.
                Ev::Connected | Ev::Disconnected => {
                    // A pad going away (switched off, asleep) ends the mouse,
                    // so nothing stays grabbed or held for it. Through the
                    // presses' own channel, after any Select + B before it.
                    if event == Ev::Disconnected && send.unbounded_send((Nav::MouseOff, false)).is_err() {
                        return;
                    }
                    if let PadId::Real(id) = id {
                        held.remove(&id);
                        pad_files();
                        let name = gilrs.as_ref().map(|gilrs| gilrs.gamepad(id).os_name().to_string()).unwrap_or_default();
                        let someone = event == Ev::Connected && someone_arrived(&name);
                        if event == Ev::Connected {
                            away.came(&name, someone);
                        } else {
                            away.went(&name, pad.pressed_at, now, since_boot());
                        }
                        // A controller turned on (its receiver shows it as a
                        // new pad) turns the TV on. Not the pads gilrs finds
                        // as it starts, nor ones a program made (tv.rs), nor
                        // one whose receiver only reset.
                        if event == Ev::Disconnected {
                            gone.insert(name, now);
                        } else if pads_since.elapsed() >= PADS_SETTLING && someone {
                            if back_again(&gone, &name, now) {
                                eprintln!("molcajete: {name} went and came straight back: the TV is left as it is");
                            } else {
                                crate::tv::ask(crate::tv::Ask::Pad(true));
                            }
                        }
                    } else if event == Ev::Disconnected {
                        away.went(PREVIEW_NAME, pad.pressed_at, now, since_boot());
                    }
                    if debug {
                        eprintln!("molcajete: pad {id:?} {event:?}");
                    }
                }
                Ev::Axis(Axis::RightStickX, value) => pad.rx = value,
                Ev::Axis(Axis::RightStickY, value) => pad.ry = value,
                _ => {}
            }
            if matches!(event, Ev::Pressed(_)) || matches!(event, Ev::Axis(_, value) if value.abs() > TILT) {
                LAST_USED.store((now.saturating_duration_since(*EPOCH).as_millis() as u64).max(1), Ordering::Relaxed);
                if RESTING.load(Ordering::Relaxed) {
                    if send.unbounded_send((Nav::Wake, false)).is_err() {
                        return;
                    }
                    continue;
                }
            }
            if pointing {
                let button = match event {
                    Ev::Pressed(button) => Some((button, true)),
                    Ev::Released(button) => Some((button, false)),
                    _ => None,
                };
                // A pad that goes away with A or X down never sends its
                // release: let go for it, or the browser goes on dragging
                // whatever another pad points at.
                if event == Ev::Disconnected {
                    for click in let_go_for(&mut pressed_by, id) {
                        pointer.button(click, false);
                        let _ = browse.unbounded_send(Browse::Cursor { x: pointer.x, y: pointer.y, pressed: pointer.held() });
                    }
                }
                let press = button.and_then(|(button, down)| {
                    // Only a pad already grabbed: before that its presses
                    // reach the app too. Letting go always counts.
                    if mousing {
                        mouse_button(button, down, pad.select).filter(|_| !down || grabbed_here(&held, id)).map(|click| Ok((click, down)))
                    } else {
                        browse_button(button, down, pad.select).map(|press| press.map(|click| (click, down)))
                    }
                });
                match press {
                    Some(Ok((click, down))) => {
                        pointer.button(click, down);
                        pressed_by.retain(|(_, held)| *held != click);
                        if down {
                            pressed_by.push((id, click));
                        }
                        if debug {
                            eprintln!("molcajete: pointer {click:?} {} at ({:.0}, {:.0})", if down { "down" } else { "up" }, pointer.x, pointer.y);
                        }
                        let _ = browse.unbounded_send(Browse::Cursor { x: pointer.x, y: pointer.y, pressed: pointer.held() });
                    }
                    Some(Err(key)) => {
                        if debug {
                            eprintln!("molcajete: browser {key:?}");
                        }
                        let _ = browse.unbounded_send(key);
                    }
                    None => {}
                }
            }
            let nav = match event {
                Ev::Pressed(button) if dpad(button).is_some() => {
                    let nav = dpad(button).map(|nav| with_select(nav, pad.select));
                    pad.dpad = nav.map(|nav| Held::new(nav, now));
                    nav
                }
                Ev::Released(button) if dpad(button).is_some() => {
                    // Whichever it was as it went down, with Select or not.
                    let was = |select| dpad(button).map(|nav| with_select(nav, select));
                    if pad.dpad.is_some_and(|held| Some(held.what) == was(false) || Some(held.what) == was(true)) {
                        pad.dpad = None;
                    }
                    None
                }
                Ev::Pressed(Button::South) => Some(Nav::Select),
                Ev::Pressed(Button::East) => Some(b_button(pad.select)),
                Ev::Pressed(Button::North) if pad.select => Some(Nav::Keyboard),
                Ev::Pressed(Button::North) => Some(Nav::Details),
                Ev::Pressed(Button::West) => Some(Nav::Secondary),
                Ev::Pressed(Button::LeftTrigger) => Some(Nav::Jump { on: false }),
                Ev::Pressed(Button::RightTrigger) => Some(Nav::Jump { on: true }),
                Ev::Pressed(Button::Mode) => Some(if pad.select { Nav::Quick } else { Nav::HomeButton }),
                Ev::Pressed(button @ (Button::Select | Button::Start)) => {
                    let both_before = pad.select && pad.start;
                    if button == Button::Select { pad.select = true } else { pad.start = true }
                    // Not as the mouse: Start is not search there, even if
                    // the mouse has gone when it is let go of.
                    pad.start_alone = button == Button::Start && !pad.select && !mousing;
                    (pad.select && pad.start && !both_before).then_some(Nav::Home)
                }
                Ev::Released(Button::Select) => {
                    pad.select = false;
                    // Up or down still held is the app's now, not the volume.
                    pad.dpad = pad.dpad.filter(|held| !matches!(held.what, Nav::Volume { .. }));
                    None
                }
                Ev::Released(Button::Start) => {
                    pad.start = false;
                    std::mem::take(&mut pad.start_alone).then_some(Nav::Search)
                }
                Ev::Axis(axis @ (Axis::LeftStickX | Axis::LeftStickY), value) => {
                    if axis == Axis::LeftStickX { pad.x = value } else { pad.y = value }
                    let tilt = pad.tilt();
                    if tilt == pad.stick.map(|held| held.what) {
                        None
                    } else {
                        pad.stick = tilt.map(|nav| Held::new(nav, now));
                        tilt
                    }
                }
                Ev::Disconnected => {
                    pads.remove(&id);
                    None
                }
                _ => None,
            };
            // A press that means nothing here (a trigger, a stick click) still keeps the sleep timer from sleeping; the
            // rest snooze it on their way (`Home::on_pad`), in order. Start
            // and Select are halves of gestures that act on release or with
            // another button, and go that way too.
            if nav.is_none() && matches!(event, Ev::Pressed(button) if !matches!(button, Button::Start | Button::Select)) {
                *LAST_PRESS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(now);
            }
            if let Some(nav) = nav {
                // Not what is played in a game: hours of it were nearly all of
                // the session log.
                if debug && (nav.anywhere() || own.load(Ordering::Relaxed)) {
                    eprintln!("molcajete: pad {id:?} {event:?} -> {nav:?}");
                }
                // With `nav` on the interface thread and the frames after it,
                // the time from a press to the screen (MOLCAJETE_TIMING).
                crate::timing::note(|| format!("pad {nav:?}"));
                if send.unbounded_send((nav, false)).is_err() {
                    return;
                }
            }
        }
        let now = Instant::now();
        if pointing {
            // As the mouse, only the sticks of pads already grabbed.
            let steering = || pads.iter().filter(|(id, _)| !mousing || grabbed_here(&held, **id)).map(|(_, pad)| pad);
            let left = furthest(steering().map(|pad| (pad.x, pad.y)));
            let right = furthest(steering().map(|pad| (pad.rx, pad.ry)));
            if pointer.tick(now, left, right) {
                if debug && logged_at.elapsed() >= Duration::from_millis(250) {
                    logged_at = now;
                    eprintln!("molcajete: pointer at ({:.0}, {:.0}), stick ({:.2}, {:.2})", pointer.x, pointer.y, left.0, left.1);
                }
                let _ = browse.unbounded_send(Browse::Cursor { x: pointer.x, y: pointer.y, pressed: pointer.held() });
            }
        }
        for (id, pad) in &mut pads {
            let (x, y) = (pad.x, pad.y);
            for held in pad.holds() {
                if let Some(nav) = held.repeat(now) {
                    if debug && own.load(Ordering::Relaxed) {
                        eprintln!("molcajete: pad {id:?} repeat -> {nav:?} (stick {x:.2}, {y:.2})");
                    }
                    if send.unbounded_send((nav, true)).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receiver_that_resets_is_nobody_arriving() {
        let now = Instant::now();
        let mut gone = HashMap::new();
        // Never gone, or a while ago: someone turned it on.
        assert!(!back_again(&gone, "8BitDo", now));
        gone.insert("8BitDo".to_string(), now);
        assert!(!back_again(&gone, "8BitDo", now + BACK_AGAIN));
        // Straight back, and only the one that went.
        assert!(back_again(&gone, "8BitDo", now + Duration::from_millis(900)));
        assert!(!back_again(&gone, "DualSense", now + Duration::from_millis(900)));
    }

    /// The moments (in ms after the press) a hold repeats, checking every
    /// millisecond for `for_ms`.
    fn repeats(for_ms: u64) -> Vec<u64> {
        let start = Instant::now();
        let mut held = Held::new((), start);
        (0..=for_ms).filter(|&ms| held.repeat(start + Duration::from_millis(ms)).is_some()).collect()
    }

    #[test]
    fn select_makes_chords_over_an_app_of_some_buttons_only() {
        assert_eq!(with_select(Nav::Up, true), Nav::Volume { up: true });
        assert_eq!(with_select(Nav::Down, true), Nav::Volume { up: false });
        assert_eq!(with_select(Nav::Left, true), Nav::Left);
        assert_eq!(with_select(Nav::Up, false), Nav::Up);
        for button in [Button::East, Button::North, Button::Start, Button::Mode, Button::DPadUp, Button::DPadDown] {
            assert!(makes_chord(button), "{button:?}");
        }
        // Steam's keyboard (Select + X), and whatever a game does with it.
        for button in [Button::West, Button::South, Button::DPadLeft, Button::DPadRight, Button::RightTrigger, Button::LeftThumb] {
            assert!(!makes_chord(button), "{button:?}");
        }
    }

    #[test]
    fn a_fresh_press_goes_round_and_a_held_one_stops() {
        assert_eq!(cycle(0, 3, true, false), 1);
        assert_eq!(cycle(2, 3, true, false), 0);
        assert_eq!(cycle(0, 3, false, false), 2);
        assert_eq!(cycle(2, 3, true, true), 2);
        assert_eq!(cycle(0, 3, false, true), 0);
        assert_eq!(cycle(1, 3, false, true), 0);
        assert_eq!(cycle(0, 0, true, false), 0);
    }

    #[test]
    fn gap_speeds_up_after_a_while() {
        assert_eq!(repeat_gap(Duration::ZERO), REPEAT);
        assert_eq!(repeat_gap(Duration::from_millis(1499)), REPEAT);
        assert_eq!(repeat_gap(Duration::from_millis(1500)), REPEAT_FAST);
        assert_eq!(repeat_gap(Duration::from_secs(10)), REPEAT_FAST);
    }

    #[test]
    fn held_repeats_after_a_delay_then_faster() {
        let times = repeats(2000);
        // 380 ms to the first, then every 150 ms until 1.5 s, then every 70.
        assert_eq!(&times[..8], &[380, 530, 680, 830, 980, 1130, 1280, 1430]);
        assert_eq!(&times[8..], &[1580, 1650, 1720, 1790, 1860, 1930, 2000]);
    }

    #[test]
    fn a_late_check_sends_one_repeat_not_a_burst() {
        let start = Instant::now();
        let mut held = Held::new((), start);
        let late = start + Duration::from_millis(1000);
        assert!(held.repeat(late).is_some());
        assert!(held.repeat(late).is_none());
        assert_eq!(held.wait(late), REPEAT);
    }

    #[test]
    fn only_the_pad_holding_the_mouse_button_lets_go_of_it() {
        // Pad 2 drags; pad 1, which held A before, goes away: still dragging.
        let mut pressed_by = vec![(2, Click::Left), (3, Click::Right)];
        assert_eq!(let_go_for(&mut pressed_by, 1), []);
        assert_eq!(pressed_by.len(), 2);
        // Pad 2 goes away: let go, and only once. So does the right button's.
        assert_eq!(let_go_for(&mut pressed_by, 2), [Click::Left]);
        assert_eq!(let_go_for(&mut pressed_by, 2), []);
        assert_eq!(let_go_for(&mut pressed_by, 3), [Click::Right]);
        assert!(pressed_by.is_empty());
    }

    #[test]
    fn the_preview_pad_can_go_away() {
        assert_eq!(Ev::parse("disconnect"), Some(Ev::Disconnected));
    }

    #[test]
    fn the_preview_pad_reads_gilrs_names() {
        assert_eq!(Ev::parse("press South"), Some(Ev::Pressed(Button::South)));
        assert_eq!(Ev::parse("release RightTrigger"), Some(Ev::Released(Button::RightTrigger)));
        assert_eq!(Ev::parse("axis LeftStickY -0.5"), Some(Ev::Axis(Axis::LeftStickY, -0.5)));
        assert_eq!(Ev::parse("axis LeftStickY far"), None);
        assert_eq!(Ev::parse("press Nothing"), None);
    }

    #[test]
    fn browser_buttons() {
        assert_eq!(browse_button(Button::South, true, false), Some(Ok(Click::Left)));
        assert_eq!(browse_button(Button::South, false, false), Some(Ok(Click::Left)));
        assert_eq!(browse_button(Button::West, true, false), Some(Ok(Click::Right)));
        // Select + X is Steam's; X let go of always lets go.
        assert_eq!(browse_button(Button::West, true, true), None);
        assert_eq!(browse_button(Button::West, false, true), Some(Ok(Click::Right)));
        assert_eq!(browse_button(Button::East, true, false), Some(Err(Browse::Back)));
        // Select + B is the mouse, not back.
        assert_eq!(browse_button(Button::East, true, true), None);
        assert_eq!(browse_button(Button::East, false, false), None);
        assert_eq!(browse_button(Button::LeftTrigger, true, false), Some(Err(Browse::Tab { next: false })));
        assert_eq!(browse_button(Button::RightTrigger, true, false), Some(Err(Browse::Tab { next: true })));
        assert_eq!(browse_button(Button::North, true, false), Some(Err(Browse::Bars)));
        // Select + Y is the keyboard, not the bars.
        assert_eq!(browse_button(Button::North, true, true), None);
        assert_eq!(browse_button(Button::Start, true, false), None);
    }

    #[test]
    fn select_and_b_is_the_mouse() {
        assert_eq!(b_button(true), Nav::Mouse);
        // B alone is still back.
        assert_eq!(b_button(false), Nav::Back);
    }

    #[test]
    fn mouse_buttons() {
        assert_eq!(mouse_button(Button::South, true, false), Some(Click::Left));
        assert_eq!(mouse_button(Button::East, true, false), Some(Click::Right));
        assert_eq!(mouse_button(Button::East, false, false), Some(Click::Right));
        // B of Select + B turns the mouse off and clicks nothing; a B let go
        // of with Select down since still lets go of the right button.
        assert_eq!(mouse_button(Button::East, true, true), None);
        assert_eq!(mouse_button(Button::East, false, true), Some(Click::Right));
        // The browser's own keys are not the mouse's.
        for button in [Button::North, Button::West, Button::LeftTrigger, Button::RightTrigger, Button::Start, Button::Select, Button::Mode] {
            assert_eq!(mouse_button(button, true, false), None, "{button:?}");
        }
    }

    /// `catch_up`'s events as (type, code, value), reports left out.
    fn caught_up(then: &Shown, now: &Shown, pass: Option<u16>) -> Vec<(u16, u16, i32)> {
        catch_up(then, now, pass).iter().filter(|event| event.event_type().0 != 0).map(|event| (event.event_type().0, event.code(), event.value())).collect()
    }

    const SELECT: u16 = 0x13a;
    const B: u16 = 0x131;
    const X: u16 = 0x133;

    #[test]
    fn a_select_chord_shows_the_app_select_let_go_of_and_hides_the_b() {
        let then = Shown { keys: vec![SELECT], axes: vec![] };
        let now = Shown { keys: vec![], axes: vec![] };
        assert_eq!(caught_up(&then, &now, None), [(1, SELECT, 1), (1, SELECT, 0)]);
        // B still held as the keyboard takes over: hidden still.
        let now = Shown { keys: vec![SELECT, B], axes: vec![] };
        assert!(caught_up(&then, &now, None).is_empty());
    }

    #[test]
    fn a_button_that_is_the_apps_is_passed_on_with_select_still_down() {
        let then = Shown { keys: vec![SELECT], axes: vec![] };
        let now = Shown { keys: vec![SELECT, X], axes: vec![] };
        assert_eq!(caught_up(&then, &now, Some(X)), [(1, X, 0), (1, X, 1)]);
        // Let go of again before the app could be told: a tap.
        let now = Shown { keys: vec![SELECT], axes: vec![] };
        assert_eq!(caught_up(&then, &now, Some(X)), [(1, X, 1), (1, X, 0)]);
    }

    #[test]
    fn a_moved_axis_goes_aside_past_the_smoothing_and_back() {
        let then = Shown { keys: vec![], axes: vec![(0, 0, 16), (1, 5, 16)] };
        let now = Shown { keys: vec![], axes: vec![(0, 9000, 16), (1, 5, 16)] };
        assert_eq!(caught_up(&then, &now, None), [(3, 0, 9000 - 33), (3, 0, 9000)]);
        // Each change is a report of its own.
        assert_eq!(catch_up(&then, &now, None).len(), 4);
    }

    #[test]
    fn a_write_spans_whole_microseconds() {
        let at = SystemTime::UNIX_EPOCH + Duration::new(5, 1_200_800);
        assert_eq!(micros(at, false), SystemTime::UNIX_EPOCH + Duration::new(5, 1_200_000));
        assert_eq!(micros(at, true), SystemTime::UNIX_EPOCH + Duration::new(5, 1_201_000));
        let whole = SystemTime::UNIX_EPOCH + Duration::new(5, 1_000);
        assert_eq!(micros(whole, true), whole);
    }

    #[test]
    fn the_preview_pad_counts_as_grabbed() {
        assert!(grabbed_here(&HashMap::new(), PadId::Preview));
    }

    #[test]
    fn nothing_before_the_first_delay() {
        let start = Instant::now();
        let mut held = Held::new((), start);
        assert!(held.repeat(start).is_none());
        assert!(held.repeat(start + Duration::from_millis(379)).is_none());
        assert_eq!(held.wait(start), REPEAT_DELAY);
    }

    #[test]
    fn a_bad_preview_pad_script_never_panics() {
        for text in crate::fuzz::texts("press South\nrelease South\naxis LeftStickX 0.7\naxis LeftStickY -1e309\ndisconnect\n") {
            for line in text.lines().chain([text.as_str()]) {
                Ev::parse(line);
            }
        }
    }
}
