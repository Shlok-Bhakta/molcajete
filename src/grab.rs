//! Exclusive controller reading for the on-screen keyboard.
//!
//! While the keyboard is open, every controller is grabbed (EVIOCGRAB), so its
//! buttons go only to the keyboard and not also to the app behind it. When the
//! keyboard closes, the grab is released and the pads behave as before.
//!
//! The button map follows ES-DE's keyboard (A presses, B goes back, LB is
//! backspace, RB space, LT shift, RT alt), with its repeat timings. What ES-DE
//! has no button for sits on the buttons it leaves free; see `Pad::input`.

use std::{
    collections::HashSet,
    os::fd::AsRawFd,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use evdev::{AbsoluteAxisCode, EventSummary, KeyCode, SynchronizationCode, raw_stream::RawDevice};
use futures::channel::mpsc::UnboundedSender;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// What the keyboard needs from a controller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// D-pad or left stick: focus to the next key. Wraps around a row.
    Move(Dir),
    /// The same direction still held: stops at the end of a row.
    Repeat(Dir),
    /// A: press the focused key.
    Press,
    /// B: put the keyboard away.
    Back,
    /// LB: delete the character before the text cursor. Repeats.
    Backspace,
    /// RB: a space.
    Space,
    /// LT: shift on or off.
    Shift,
    /// RT: the accents layer on or off.
    Alt,
    /// X: the next field (Tab).
    NextField,
    /// Y: the previous field (Shift + Tab).
    PreviousField,
    /// Right stick: move the text cursor (the arrow keys). Repeats.
    Cursor(Dir),
    /// Start: Enter, leaving the keyboard up.
    Enter,
    /// Select + Y, or the home button: put the keyboard away.
    Close,
    /// Select + Start, in either order: back to the home screen, as it is
    /// everywhere else.
    Home,
    /// Right stick click: move the keyboard to the other end of the screen.
    Flip,
    /// Select + B: the controller as a mouse in the keyboard's place.
    Mouse,
    /// A key clicked with a mouse, by its place on the board.
    Click(usize),
}

/// How far a stick has to tilt before it counts, as a share of its range.
const TILT: f32 = 0.6;

/// When a held button repeats: after `delay`, then every `every`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub delay: Duration,
    pub every: Duration,
}

/// Moving focus, and the text cursor (ES-DE's navigation repeat).
pub const MOVE_REPEAT: Timing = Timing { delay: Duration::from_millis(400), every: Duration::from_millis(70) };
/// Backspace (ES-DE's delete repeat).
pub const DELETE_REPEAT: Timing = Timing { delay: Duration::from_millis(600), every: Duration::from_millis(90) };

/// Something held down that repeats.
#[derive(Clone, Copy, Debug)]
pub struct Repeat {
    /// What each repeat sends.
    pub key: Key,
    every: Duration,
    due: Instant,
}

impl Repeat {
    /// Pressed at `now`; the first press has been sent already.
    pub fn new(key: Key, now: Instant, timing: Timing) -> Self {
        Repeat { key, every: timing.every, due: now + timing.delay }
    }

    /// What to send if a repeat is due at `now`. Counted from when it was
    /// due, so a late wake-up keeps the rhythm, but never more than one
    /// behind: a stalled thread does not send a burst.
    pub fn tick(&mut self, now: Instant) -> Option<Key> {
        if now < self.due {
            return None;
        }
        let next = self.due + self.every;
        self.due = if next > now { next } else { now + self.every };
        Some(self.key)
    }

    /// How long until the next repeat, from `now`.
    pub fn wait(&self, now: Instant) -> Duration {
        self.due.saturating_duration_since(now)
    }
}

/// One event from a pad, with sticks and triggers already scaled to -1..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Button(KeyCode, bool),
    /// A d-pad reported as a hat: -1, 0 or 1.
    Hat(AbsoluteAxisCode, i32),
    Axis(AbsoluteAxisCode, f32),
}

/// A stick: where it is and the direction it was last counted in.
#[derive(Default)]
struct Stick {
    x: f32,
    y: f32,
    dir: Option<Dir>,
    repeat: Option<Repeat>,
    /// After a catch-up read, the axes not reported since: until both have
    /// been, the position may be partly out of date, and counts for nothing.
    stale: [bool; 2],
    /// After the stick's axes were read again (`Pad::refresh_stick`): its
    /// events stamped up to then are part of that read, until a newer one
    /// (or the deadline, on a clock that can be set back).
    cutoff: Option<(Duration, Option<Instant>)>,
}

impl Stick {
    /// A stick after a catch-up read at (`x`, `y`): it counts again once both
    /// its axes have reported since (one change may have been missed).
    fn at(x: f32, y: f32) -> Stick {
        Stick { x, y, stale: [true, true], ..Stick::default() }
    }

    /// Moves one axis; returns the new direction when it changed.
    fn moved(&mut self, horizontal: bool, value: f32) -> Option<Option<Dir>> {
        if horizontal { self.x = value } else { self.y = value }
        self.stale[usize::from(!horizontal)] = false;
        if self.stale.contains(&true) {
            return None;
        }
        let dir = if self.x.abs() >= self.y.abs() {
            (self.x.abs() > TILT).then_some(if self.x > 0. { Dir::Right } else { Dir::Left })
        } else {
            // evdev's Y grows downwards.
            (self.y.abs() > TILT).then_some(if self.y > 0. { Dir::Down } else { Dir::Up })
        };
        (dir != self.dir).then(|| {
            self.dir = dir;
            dir
        })
    }
}

/// What one controller is doing, turned into keyboard presses. Pure: the
/// reading thread feeds it events and the clock.
#[derive(Default)]
pub struct Pad {
    /// The d-pad direction held down (buttons or hat), repeating.
    dpad: Option<Repeat>,
    left: Stick,
    right: Stick,
    /// LB held: backspace repeating.
    erase: Option<Repeat>,
    select: bool,
    start: bool,
    /// Each hat axis's last value (-1, 0 or 1): one that comes again changes
    /// nothing.
    hats: [i32; 2],
    /// Start went down on its own: Enter when it comes back up, unless
    /// Select joins it first and makes it Select + Start.
    start_alone: bool,
    /// After a catch-up read (see `feed`): events stamped at or before its
    /// time are already part of it and skipped, until the first newer one,
    /// or until the deadline if the stamps' clock can be set back (one set
    /// back must not freeze the pad).
    older_than: Option<(Duration, Option<Instant>)>,
    /// Each trigger, as (digital button, analog past halfway). Some pads
    /// send both for one pull; it counts once.
    triggers: [(bool, bool); 2],
}

impl Pad {
    /// Starts again from what is `held` now, after events were lost
    /// (SYN_DROPPED). Nothing goes on repeating, and no Select or Start is
    /// counted down that has come up meanwhile. The hats, sticks and triggers
    /// take their positions now without that counting as a move or a pull,
    /// so an older report of the same position read later changes nothing.
    pub fn resync(&mut self, held: &Held) {
        let down = |code: KeyCode| held.keys.contains(&code);
        self.select = down(KeyCode::BTN_SELECT);
        self.start = down(KeyCode::BTN_START);
        self.start_alone = false;
        // LB erases again when pressed again: its own release may be lost.
        self.erase = None;
        self.triggers[0].0 = down(KeyCode::BTN_TL2);
        self.triggers[1].0 = down(KeyCode::BTN_TR2);
        for (trigger, value) in self.triggers.iter_mut().zip(held.triggers) {
            // Past halfway, or still past a third if it was pulled, as in `input`.
            trigger.1 = value.is_some_and(|value| (value + 1.) / 2. > if trigger.1 { 0.33 } else { 0.5 });
        }
        self.hats = held.hats;
        self.dpad = None;
        let (x, y) = held.left.unwrap_or_default();
        self.left = Stick::at(x, y);
        let (x, y) = held.right.unwrap_or_default();
        self.right = Stick::at(x, y);
    }

    /// The stick `input` moves (false: left, true: right), if its position
    /// is partly out of date after a catch-up.
    fn stale_stick(&self, input: &Input) -> Option<bool> {
        match input {
            Input::Axis(AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y, _) => self.left.stale.contains(&true).then_some(false),
            Input::Axis(AbsoluteAxisCode::ABS_RX | AbsoluteAxisCode::ABS_RY, _) => self.right.stale.contains(&true).then_some(true),
            _ => None,
        }
    }

    /// A stick put where `held`, its axes read just now, says it is: a small
    /// catch-up of its own. Its direction then counts (it is where the stick
    /// really points), and its events stamped up to that read are skipped.
    fn refresh_stick(&mut self, right: bool, held: &Held, now: Instant) -> Option<Key> {
        let stick = if right { &mut self.right } else { &mut self.left };
        stick.stale = [false, false];
        let (x, y) = (if right { held.right } else { held.left })?;
        stick.y = y;
        stick.cutoff = Some((held.taken, (!held.steady).then(|| now + OLDER_FOR)));
        // Counted through `input`, as a report of X would be.
        self.input(Input::Axis(if right { AbsoluteAxisCode::ABS_RX } else { AbsoluteAxisCode::ABS_X }, x), now)
    }

    /// Whether `input`, stamped `stamp`, is a stick event from before its
    /// stick's axes were read again (and so part of that read).
    fn before_stick_read(&mut self, input: &Input, stamp: Duration, now: Instant) -> bool {
        let stick = match input {
            Input::Axis(AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y, _) => &mut self.left,
            Input::Axis(AbsoluteAxisCode::ABS_RX | AbsoluteAxisCode::ABS_RY, _) => &mut self.right,
            _ => return false,
        };
        match stick.cutoff {
            Some((cutoff, until)) if stamp <= cutoff && until.is_none_or(|until| now < until) => true,
            _ => {
                stick.cutoff = None;
                false
            }
        }
    }

    /// One event at `now`: the press it makes, if any.
    pub fn input(&mut self, input: Input, now: Instant) -> Option<Key> {
        match input {
            Input::Button(code, true) => self.button(code, now),
            Input::Button(code, false) => {
                match code {
                    KeyCode::BTN_SELECT => self.select = false,
                    KeyCode::BTN_START => {
                        self.start = false;
                        return std::mem::take(&mut self.start_alone).then_some(Key::Enter);
                    }
                    KeyCode::BTN_TL => self.erase = None,
                    KeyCode::BTN_TL2 => self.triggers[0].0 = false,
                    KeyCode::BTN_TR2 => self.triggers[1].0 = false,
                    _ => {
                        if let Some(dir) = dpad_dir(code)
                            && self.dpad.is_some_and(|held| held.key == Key::Repeat(dir))
                        {
                            self.dpad = None;
                        }
                    }
                }
                None
            }
            // Some pads report the d-pad as a hat instead of buttons.
            Input::Hat(hat, value) => {
                let axis = usize::from(hat == AbsoluteAxisCode::ABS_HAT0Y);
                if std::mem::replace(&mut self.hats[axis], value.signum()) == value.signum() {
                    return None;
                }
                let (back, forward) = if hat == AbsoluteAxisCode::ABS_HAT0X { (Dir::Left, Dir::Right) } else { (Dir::Up, Dir::Down) };
                let dir = match value {
                    ..0 => back,
                    1.. => forward,
                    // Centred: ends a hold on this axis only.
                    0 => {
                        if self.dpad.is_some_and(|held| held.key == Key::Repeat(back) || held.key == Key::Repeat(forward)) {
                            self.dpad = None;
                        }
                        return None;
                    }
                };
                self.dpad = Some(Repeat::new(Key::Repeat(dir), now, MOVE_REPEAT));
                Some(Key::Move(dir))
            }
            // Analog triggers: a pull past halfway, let go below a third, so
            // a trigger resting near the middle does not flicker.
            Input::Axis(axis @ (AbsoluteAxisCode::ABS_Z | AbsoluteAxisCode::ABS_RZ), value) => {
                let slot = usize::from(axis == AbsoluteAxisCode::ABS_RZ);
                let pulled = (value + 1.) / 2.;
                self.trigger(slot, |trigger| trigger.1 = pulled > if trigger.1 { 0.33 } else { 0.5 })
            }
            Input::Axis(axis @ (AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y), value) => {
                let dir = self.left.moved(axis == AbsoluteAxisCode::ABS_X, value)?;
                self.left.repeat = dir.map(|dir| Repeat::new(Key::Repeat(dir), now, MOVE_REPEAT));
                dir.map(Key::Move)
            }
            Input::Axis(axis @ (AbsoluteAxisCode::ABS_RX | AbsoluteAxisCode::ABS_RY), value) => {
                let dir = self.right.moved(axis == AbsoluteAxisCode::ABS_RX, value)?;
                self.right.repeat = dir.map(|dir| Repeat::new(Key::Cursor(dir), now, MOVE_REPEAT));
                dir.map(Key::Cursor)
            }
            Input::Axis(..) => None,
        }
    }

    fn button(&mut self, code: KeyCode, now: Instant) -> Option<Key> {
        if let Some(dir) = dpad_dir(code) {
            self.dpad = Some(Repeat::new(Key::Repeat(dir), now, MOVE_REPEAT));
            return Some(Key::Move(dir));
        }
        Some(match code {
            KeyCode::BTN_SOUTH => {
                // Pressing a key stops a held direction where it is, as in
                // ES-DE: the focus stays on the key just pressed.
                self.dpad = None;
                self.left.repeat = None;
                Key::Press
            }
            KeyCode::BTN_EAST if self.select => Key::Mouse,
            KeyCode::BTN_EAST => Key::Back,
            KeyCode::BTN_TL => {
                self.erase = Some(Repeat::new(Key::Backspace, now, DELETE_REPEAT));
                Key::Backspace
            }
            KeyCode::BTN_TR => Key::Space,
            KeyCode::BTN_TL2 => return self.trigger(0, |trigger| trigger.0 = true),
            KeyCode::BTN_TR2 => return self.trigger(1, |trigger| trigger.0 = true),
            // Linux's names for these two are swapped relative to the labels
            // on Xbox-style pads: the X button sends BTN_NORTH (0x133) and
            // the Y button BTN_WEST (0x134).
            KeyCode::BTN_NORTH => Key::NextField,
            KeyCode::BTN_WEST if self.select => Key::Close,
            KeyCode::BTN_WEST => Key::PreviousField,
            // Enter waits for the release: an Enter typed at once could
            // submit a form before Select made it Select + Start.
            KeyCode::BTN_START => {
                self.start = true;
                self.start_alone = !self.select;
                return self.select.then_some(Key::Home);
            }
            KeyCode::BTN_MODE => Key::Close,
            KeyCode::BTN_THUMBR => Key::Flip,
            KeyCode::BTN_SELECT => {
                self.select = true;
                self.start_alone = false;
                return self.start.then_some(Key::Home);
            }
            _ => return None,
        })
    }

    /// Changes one trigger's state; a pull (from neither half held to
    /// either) toggles shift or alt.
    fn trigger(&mut self, slot: usize, change: impl FnOnce(&mut (bool, bool))) -> Option<Key> {
        let was = self.triggers[slot].0 || self.triggers[slot].1;
        change(&mut self.triggers[slot]);
        let is = self.triggers[slot].0 || self.triggers[slot].1;
        (is && !was).then_some(if slot == 0 { Key::Shift } else { Key::Alt })
    }

    fn repeats(&mut self) -> impl Iterator<Item = &mut Repeat> {
        self.dpad.iter_mut().chain(&mut self.left.repeat).chain(&mut self.right.repeat).chain(&mut self.erase)
    }

    /// The repeats due at `now`.
    pub fn tick(&mut self, now: Instant) -> Vec<Key> {
        self.repeats().filter_map(|held| held.tick(now)).collect()
    }

    /// How long until the next repeat is due, if anything is held.
    pub fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.repeats().map(|held| held.wait(now)).min()
    }
}

/// A press by name, for screenshots (`MOLCAJETE_PREVIEW_KEYS`).
pub fn preview_key(name: &str) -> Option<Key> {
    Some(match name.trim() {
        "left" => Key::Move(Dir::Left),
        "right" => Key::Move(Dir::Right),
        "up" => Key::Move(Dir::Up),
        "down" => Key::Move(Dir::Down),
        "press" => Key::Press,
        "shift" => Key::Shift,
        "alt" => Key::Alt,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "flip" => Key::Flip,
        "home" => Key::Home,
        _ => return None,
    })
}

fn dpad_dir(code: KeyCode) -> Option<Dir> {
    match code {
        KeyCode::BTN_DPAD_LEFT => Some(Dir::Left),
        KeyCode::BTN_DPAD_RIGHT => Some(Dir::Right),
        KeyCode::BTN_DPAD_UP => Some(Dir::Up),
        KeyCode::BTN_DPAD_DOWN => Some(Dir::Down),
        _ => None,
    }
}

/// Starts grabbing every controller and sending keyboard moves until `open`
/// goes false. A pad that comes, or comes back, while it is open is taken
/// too: the home screen does not read the pads while the keyboard is open,
/// so a Bluetooth pad that slept and woke would reach nothing, and nothing
/// could put the keyboard away.
pub fn grab(open: Arc<AtomicBool>, send: UnboundedSender<Key>) {
    let _ = std::thread::Builder::new().name("keyboard-pads".into()).spawn(move || {
        let mut seen = HashSet::new();
        // Pads whose reader gave up (another program still held the pad),
        // to be tried again.
        let again = Arc::new(std::sync::Mutex::new(Vec::<Node>::new()));
        while open.load(Ordering::Relaxed) {
            for node in std::mem::take(&mut *again.lock().unwrap_or_else(|poisoned| poisoned.into_inner())) {
                seen.remove(&node);
            }
            // Only the names are listed each time, with each node's number,
            // which is new when a pad comes back under the same name; a
            // device is opened once.
            let listing = std::fs::read_dir("/dev/input")
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
                        .filter_map(|entry| Some((entry.path(), std::os::unix::fs::MetadataExt::ino(&entry.metadata().ok()?))))
                        .collect()
                })
                .unwrap_or_default();
            for (path, node) in newcomers(&mut seen, listing) {
                // Not readable yet (just made, its permissions still being
                // set): looked at again next time.
                let Ok(device) = RawDevice::open(&path) else { continue };
                seen.insert((path.clone(), node));
                if !device.supported_keys().is_some_and(|keys| keys.contains(KeyCode::BTN_SOUTH)) {
                    continue;
                }
                let (open, send, again) = (open.clone(), send.clone(), again.clone());
                let _ = std::thread::Builder::new().name("keyboard-pad".into()).spawn(move || {
                    match read(device, &open, &send) {
                        Ok(()) => {}
                        // Unplugged (or switched off) while the keyboard was
                        // open: nothing went wrong, and there is nothing to
                        // try again; one that comes back is a new device.
                        Err(error) if unplugged(&error) => {
                            if std::env::var_os("MOLCAJETE_DEBUG").is_some() {
                                eprintln!("molcajete: keyboard: {} went away", path.display());
                            }
                        }
                        Err(error) => {
                            eprintln!("molcajete: keyboard could not use {}: {error}", path.display());
                            again.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((path, node));
                        }
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Whether reading a pad failed because it is gone (ENODEV).
fn unplugged(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::ENODEV)
}

/// A device node: its path and its inode number.
type Node = (PathBuf, u64);

/// The devices in `listing` not looked at yet. Ones gone from it are
/// forgotten, so a pad that comes back is looked at again, also under the
/// same name (its node is new).
fn newcomers(seen: &mut HashSet<Node>, listing: Vec<Node>) -> Vec<Node> {
    seen.retain(|node| listing.contains(node));
    listing.into_iter().filter(|node| !seen.contains(node)).collect()
}

fn read(mut device: RawDevice, open: &AtomicBool, send: &UnboundedSender<Key>) -> std::io::Result<()> {
    // Not until the buttons that opened it are let go (up to two seconds):
    // over a game that reads the pad itself, a grab with Select and Y down
    // would leave them down in the game until the keyboard closed.
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(2)
        && open.load(Ordering::Relaxed)
        && device.get_key_state().is_ok_and(|keys| keys.iter().next().is_some())
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The home screen holds the pads while it is in front (input.rs) and
    // lets go within a moment of the keyboard opening.
    let mut tries = 0;
    while let Err(error) = device.grab() {
        tries += 1;
        if tries >= 50 || !open.load(Ordering::Relaxed) {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Stick ranges, to turn raw values into -1..1.
    let ranges = device.get_abs_state().ok();
    let scale = |axis: AbsoluteAxisCode, value: i32| -> f32 {
        let Some(info) = ranges.as_ref().map(|state| state[axis.0 as usize]) else { return 0. };
        let (min, max) = (info.minimum as f32, info.maximum as f32);
        if max <= min { 0. } else { (value as f32 - min) / (max - min) * 2. - 1. }
    };
    // Select may still be held from the Select + Y that opened the keyboard;
    // Y again then closes it. Start held already makes Select + Start too.
    // (Reading what is held drops the key events queued before it, in the
    // kernel, so the two never disagree.)
    let held = device.get_key_state().ok();
    let down = |code| held.as_ref().is_some_and(|keys| keys.contains(code));
    let mut pad = Pad { select: down(KeyCode::BTN_SELECT), start: down(KeyCode::BTN_START), ..Pad::default() };
    let fd = device.as_raw_fd();
    // Not blocking, so a read never waits for the next press: the keyboard
    // closing must be noticed.
    nonblocking(fd)?;
    // Stamped on the monotonic clock if the device takes it, which is never
    // set back; else on the wall clock (evdev's default).
    let steady = monotonic_stamps(fd);
    // What is held now, for catching up after lost events. One that cannot
    // be read counts as nothing held, so no repeat goes on.
    // `with_keys`: the keys too, which flushes the key events still queued
    // (so only at a catch-up, never while presses are coming in).
    let now_held = |device: &RawDevice, with_keys: bool| -> Held {
        // The axes, then the time on the clock events are stamped with: axis
        // events stamped up to it are part of what was read (the kernel keeps
        // them queued through the read). Then the keys, which flushes every
        // key event still queued, so any read after this are new.
        // A stick's refresh (no keys) takes its cutoff before the read
        // instead: a release just after the read must not fall before it.
        let before = stamp_now(steady);
        let axes = device.get_abs_state().ok();
        let taken = if with_keys { stamp_now(steady) } else { before };
        let keys = if with_keys { device.get_key_state().map(|keys| keys.iter().collect()).unwrap_or_default() } else { Vec::new() };
        let raw = |axis: AbsoluteAxisCode| axes.as_ref().map(|state| state[axis.0 as usize].value);
        let at = |axis: AbsoluteAxisCode| raw(axis).map(|value| scale(axis, value));
        let stick = |x, y| at(x).zip(at(y));
        Held {
            keys,
            triggers: [at(AbsoluteAxisCode::ABS_Z), at(AbsoluteAxisCode::ABS_RZ)],
            hats: [raw(AbsoluteAxisCode::ABS_HAT0X).unwrap_or(0).signum(), raw(AbsoluteAxisCode::ABS_HAT0Y).unwrap_or(0).signum()],
            left: stick(AbsoluteAxisCode::ABS_X, AbsoluteAxisCode::ABS_Y),
            right: stick(AbsoluteAxisCode::ABS_RX, AbsoluteAxisCode::ABS_RY),
            taken,
            steady,
        }
    };

    while open.load(Ordering::Relaxed) {
        // Wait up to 50 ms for input, so closing the keyboard is noticed
        // quickly, or less when a repeat is due sooner.
        let wait = pad.wait(Instant::now()).map_or(50, |wait| (wait.as_micros().div_ceil(1000) as i32).min(50));
        let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, wait) };
        if ready > 0 {
            // The raw events, in order and stamped, SYN_DROPPED included.
            // After a drop the state is read again (`feed`).
            let events: Vec<_> = match device.fetch_events() {
                Ok(events) => events.collect(),
                Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => Vec::new(),
                Err(error) => return Err(error),
            };
            let batch = events.into_iter().filter_map(|event| {
                let stamp = since_epoch(event.timestamp());
                Some(match event.destructure() {
                    EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => Raw::Dropped,
                    EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => Raw::Report,
                    EventSummary::Key(_, code, 1) => Raw::Input(Input::Button(code, true), stamp),
                    EventSummary::Key(_, code, 0) => Raw::Input(Input::Button(code, false), stamp),
                    EventSummary::AbsoluteAxis(_, hat @ (AbsoluteAxisCode::ABS_HAT0X | AbsoluteAxisCode::ABS_HAT0Y), value) => {
                        Raw::Input(Input::Hat(hat, value), stamp)
                    }
                    EventSummary::AbsoluteAxis(_, axis, value) => Raw::Input(Input::Axis(axis, scale(axis, value)), stamp),
                    _ => return None,
                })
            });
            let batch: Vec<Raw> = batch.collect();
            for key in feed(&mut pad, batch, Instant::now(), |with_keys| now_held(&device, with_keys)) {
                if send.unbounded_send(key).is_err() {
                    return Ok(());
                }
            }
        }
        for key in pad.tick(Instant::now()) {
            if send.unbounded_send(key).is_err() {
                return Ok(());
            }
        }
    }
    device.ungrab()
}

/// One event from a pad's raw stream, as the reader passes it on.
enum Raw {
    /// SYN_DROPPED: the kernel lost events.
    Dropped,
    /// SYN_REPORT: the end of a packet.
    Report,
    /// An input, with the time the kernel stamped on it.
    Input(Input, Duration),
}

/// A stamp as the time since 1970.
fn since_epoch(time: std::time::SystemTime) -> Duration {
    time.duration_since(std::time::UNIX_EPOCH).unwrap_or_default()
}

/// How long after a catch-up read events stamped before it are still
/// looked for, when the stamps' clock can be set back.
const OLDER_FOR: Duration = Duration::from_secs(1);

/// Asks the device to stamp events on the monotonic clock (EVIOCSCLOCKID).
fn monotonic_stamps(fd: std::os::fd::RawFd) -> bool {
    const EVIOCSCLOCKID: libc::c_ulong = 0x4004_45a0;
    let clock: libc::c_int = libc::CLOCK_MONOTONIC;
    // Safe: the ioctl reads one int from the address given.
    unsafe { libc::ioctl(fd, EVIOCSCLOCKID as _, &clock) == 0 }
}

/// Now, on the clock events are stamped with.
fn stamp_now(steady: bool) -> Duration {
    if !steady {
        return since_epoch(std::time::SystemTime::now());
    }
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // Safe: clock_gettime writes the timespec given.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    Duration::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// What is held at a moment, read from the device: the buttons down, each
/// analog trigger's position and the sticks' (-1..1), and the hats (-1, 0
/// or 1). What cannot be read is at rest.
#[derive(Default)]
pub struct Held {
    pub keys: Vec<KeyCode>,
    pub triggers: [Option<f32>; 2],
    pub hats: [i32; 2],
    pub left: Option<(f32, f32)>,
    pub right: Option<(f32, f32)>,
    /// When it was read, on the clock events are stamped with...
    pub taken: Duration,
    /// ...and whether that clock is one that is never set back.
    pub steady: bool,
}

/// Passes one batch of events read together to `pad`, and returns the
/// presses. After a drop (SYN_DROPPED) the pad catches up with `now_held`,
/// the device's state read then. What is already part of that read is
/// skipped rather than counted twice: the rest of this batch, and axis
/// events stamped before it, wherever they turn up (the lost packet's tail,
/// ones the kernel kept queued through the read). Everything else is new.
fn feed(pad: &mut Pad, batch: impl IntoIterator<Item = Raw>, now: Instant, mut now_held: impl FnMut(bool) -> Held) -> Vec<Key> {
    let mut keys = Vec::new();
    // The rest of the batch a drop came in was read before the catch-up, and
    // is part of it.
    let mut caught_up_in_batch = false;
    for raw in batch {
        match raw {
            Raw::Dropped => {
                let held = now_held(true);
                pad.resync(&held);
                pad.older_than = Some((held.taken, (!held.steady).then(|| now + OLDER_FOR)));
                caught_up_in_batch = true;
            }
            Raw::Report => {}
            // A button read in a later batch is always new: reading the keys
            // flushed the ones queued before (whatever their stamps say; a
            // driver may stamp a packet before reporting it).
            Raw::Input(Input::Button(..), _) if caught_up_in_batch => {}
            Raw::Input(input @ Input::Button(..), _) => keys.extend(pad.input(input, now)),
            // Axes go by their stamps: older than the read, already part of it.
            Raw::Input(input, stamp) => {
                if let Some((taken, until)) = pad.older_than {
                    if stamp <= taken && until.is_none_or(|until| now < until) {
                        continue;
                    }
                    pad.older_than = None;
                }
                // A stick axis reporting while the other has not since the
                // catch-up (evdev sends only changes, so it may never): the
                // axes are read again now (not the keys, which would flush
                // presses), and the stick is where it is.
                if let Some(right) = pad.stale_stick(&input) {
                    keys.extend(pad.refresh_stick(right, &now_held(false), now));
                }
                if pad.before_stick_read(&input, stamp, now) {
                    continue;
                }
                keys.extend(pad.input(input, now));
            }
        }
    }
    keys
}

/// Sets O_NONBLOCK on `fd`.
fn nonblocking(fd: std::os::fd::RawFd) -> std::io::Result<()> {
    // Safe: fcntl on a descriptor this thread owns, flags only.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pad_that_goes_away_is_not_an_error() {
        assert!(unplugged(&std::io::Error::from_raw_os_error(libc::ENODEV)));
        assert!(!unplugged(&std::io::Error::from_raw_os_error(libc::EBUSY)));
        assert!(!unplugged(&std::io::Error::other("anything else")));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn press(pad: &mut Pad, code: KeyCode, now: Instant) -> Option<Key> {
        pad.input(Input::Button(code, true), now)
    }

    #[test]
    fn pads_that_come_while_open_are_taken() {
        let node = |name: &str, number: u64| (PathBuf::from(format!("/dev/input/{name}")), number);
        let mut seen = HashSet::new();
        // At first, every device is looked at.
        assert_eq!(newcomers(&mut seen, vec![node("event1", 10), node("event2", 11)]), vec![node("event1", 10), node("event2", 11)]);
        seen.extend([node("event1", 10), node("event2", 11)]);
        // Then only new ones.
        assert_eq!(newcomers(&mut seen, vec![node("event1", 10), node("event2", 11), node("event7", 12)]), vec![node("event7", 12)]);
        seen.insert(node("event7", 12));
        // A pad that goes and comes back under the same name is new again,
        // whether or not a look fell in between.
        assert!(newcomers(&mut seen, vec![node("event1", 10), node("event2", 11)]).is_empty());
        assert_eq!(newcomers(&mut seen, vec![node("event1", 10), node("event2", 11), node("event7", 13)]), vec![node("event7", 13)]);
        seen.insert(node("event7", 13));
        assert_eq!(newcomers(&mut seen, vec![node("event1", 10), node("event2", 11), node("event7", 14)]), vec![node("event7", 14)]);
    }

    #[test]
    fn button_map() {
        let now = Instant::now();
        let mut pad = Pad::default();
        let cases = [
            (KeyCode::BTN_SOUTH, Some(Key::Press)),
            (KeyCode::BTN_EAST, Some(Key::Back)),
            (KeyCode::BTN_TL, Some(Key::Backspace)),
            (KeyCode::BTN_TR, Some(Key::Space)),
            (KeyCode::BTN_NORTH, Some(Key::NextField)),
            (KeyCode::BTN_WEST, Some(Key::PreviousField)),
            (KeyCode::BTN_START, None),
            (KeyCode::BTN_MODE, Some(Key::Close)),
            (KeyCode::BTN_THUMBR, Some(Key::Flip)),
            (KeyCode::BTN_THUMBL, None),
            (KeyCode::BTN_DPAD_LEFT, Some(Key::Move(Dir::Left))),
            (KeyCode::BTN_DPAD_RIGHT, Some(Key::Move(Dir::Right))),
            (KeyCode::BTN_DPAD_UP, Some(Key::Move(Dir::Up))),
            (KeyCode::BTN_DPAD_DOWN, Some(Key::Move(Dir::Down))),
        ];
        for (code, key) in cases {
            assert_eq!(press(&mut pad, code, now), key, "{code:?}");
            pad.input(Input::Button(code, false), now);
        }
        // Releases press nothing (but Start's, which is its Enter).
        assert_eq!(pad.input(Input::Button(KeyCode::BTN_SOUTH, false), now), None);
    }

    fn holding(keys: &[KeyCode]) -> Held {
        Held { keys: keys.to_vec(), ..Held::default() }
    }

    /// An input stamped `stamp` milliseconds after 1970.
    fn at(input: Input, stamp: u64) -> Raw {
        Raw::Input(input, ms(stamp))
    }

    #[test]
    fn after_a_drop_events_stamped_before_the_read_are_skipped_and_newer_ones_count() {
        let now = Instant::now();
        let button = |code, down| Input::Button(code, down);
        let mut pad = Pad::default();
        press(&mut pad, KeyCode::BTN_START, now);
        press(&mut pad, KeyCode::BTN_TL, now);
        // A drop, then a whole Start tap and Select going down, all from
        // before the read at 10 ms, which has Select down. Nothing comes of
        // them, and nothing goes on repeating, even in silence.
        let batch = [
            Raw::Dropped,
            Raw::Report,
            at(button(KeyCode::BTN_START, true), 5),
            at(button(KeyCode::BTN_START, false), 6),
            at(button(KeyCode::BTN_SELECT, true), 7),
        ];
        let held = |_| Held { taken: ms(10), ..holding(&[KeyCode::BTN_SELECT, KeyCode::BTN_TL]) };
        assert!(feed(&mut pad, batch, now, held).is_empty());
        assert!(pad.tick(now + ms(5_000)).is_empty());
        // The very next newer packet counts, against Select really held.
        assert_eq!(feed(&mut pad, [at(button(KeyCode::BTN_START, true), 12), Raw::Report], now, |_| unreachable!()), vec![Key::Home]);
        assert_eq!(feed(&mut pad, [at(button(KeyCode::BTN_SOUTH, true), 13), Raw::Report], now, |_| unreachable!()), vec![Key::Press]);
    }

    #[test]
    fn a_button_read_after_the_catch_up_counts_whatever_its_stamp() {
        let now = Instant::now();
        let button = |code, down| Input::Button(code, down);
        // The read saw Select held; the driver stamped Select's release
        // before the read but reported it after (the keys' read flushed
        // everything queued before it). The release counts, so the next
        // Start alone is Enter, not Home.
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), ..holding(&[KeyCode::BTN_SELECT]) });
        assert!(feed(&mut pad, [at(button(KeyCode::BTN_SELECT, false), 9), Raw::Report], now, |_| unreachable!()).is_empty());
        assert_eq!(feed(&mut pad, [at(button(KeyCode::BTN_START, true), 11), Raw::Report], now, |_| unreachable!()), Vec::<Key>::new());
        assert_eq!(feed(&mut pad, [at(button(KeyCode::BTN_START, false), 12), Raw::Report], now, |_| unreachable!()), vec![Key::Enter]);
    }

    #[test]
    fn what_the_kernel_kept_queued_through_the_read_changes_nothing() {
        let now = Instant::now();
        let axis = |code, value| Input::Axis(code, value);
        // The lost packet's tail turns up in the next read: the hat right,
        // then back, both from before the read. No move, no repeat.
        let mut hat = Pad::default();
        feed(&mut hat, [Raw::Dropped], now, |_| Held { taken: ms(10), ..Held::default() });
        let tail = [at(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, 1), 8), Raw::Report, at(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, 0), 9)];
        assert!(feed(&mut hat, tail, now, |_| unreachable!()).is_empty());
        assert!(hat.tick(now + ms(5_000)).is_empty());
        // A stick read pointing down; older reports of it on the way there
        // (right, a little up, centre) are skipped, so no Up it never meant.
        let mut stick = Pad::default();
        feed(&mut stick, [Raw::Dropped], now, |_| Held { taken: ms(10), left: Some((0., 1.)), ..Held::default() });
        let older = [
            at(axis(AbsoluteAxisCode::ABS_Y, -0.8), 6),
            at(axis(AbsoluteAxisCode::ABS_Y, 0.), 7),
            at(axis(AbsoluteAxisCode::ABS_X, 0.), 8),
            at(axis(AbsoluteAxisCode::ABS_Y, 1.), 9),
        ];
        assert!(feed(&mut stick, older, now, |_| unreachable!()).is_empty());
        // A trigger read pulled is latched without a toggle; a release and
        // pull from before the read do nothing; ones after it toggle once.
        let mut trigger = Pad::default();
        feed(&mut trigger, [Raw::Dropped], now, |_| Held { taken: ms(10), triggers: [Some(1.), None], ..Held::default() });
        let before = [at(axis(AbsoluteAxisCode::ABS_Z, -1.), 8), at(axis(AbsoluteAxisCode::ABS_Z, 1.), 9)];
        assert!(feed(&mut trigger, before, now, |_| unreachable!()).is_empty());
        let after = [at(axis(AbsoluteAxisCode::ABS_Z, -1.), 11), at(axis(AbsoluteAxisCode::ABS_Z, 1.), 12)];
        assert_eq!(feed(&mut trigger, after, now, |_| unreachable!()), vec![Key::Shift]);
    }

    #[test]
    fn a_stick_with_a_change_missed_at_the_catch_up_points_where_it_really_is() {
        let now = Instant::now();
        let axis = |code, value, stamp| at(Input::Axis(code, value), stamp);
        // The catch-up saw X at the centre; X then went right just before
        // the cutoff (skipped). When Y next reports, the axes are read again
        // (X right, Y as reported): Right, not an Up it never meant.
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), left: Some((0., 0.)), ..Held::default() });
        assert!(feed(&mut pad, [axis(AbsoluteAxisCode::ABS_X, 1., 9)], now, |_| unreachable!()).is_empty());
        let read_again = |with_keys: bool| {
            assert!(!with_keys, "reading the keys would flush presses");
            Held { left: Some((1., -0.8)), taken: ms(12), ..Held::default() }
        };
        assert_eq!(feed(&mut pad, [axis(AbsoluteAxisCode::ABS_Y, -0.8, 11)], now, read_again), vec![Key::Move(Dir::Right)]);
    }

    #[test]
    fn a_stick_moved_only_sideways_after_a_catch_up_still_moves() {
        let now = Instant::now();
        // Y stays centred, so evdev never reports it: X alone reads the axes
        // again and the stick counts.
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), left: Some((0., 0.)), ..Held::default() });
        let read_again = |_| Held { left: Some((-1., 0.)), taken: ms(12), ..Held::default() };
        assert_eq!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, -1.), 11)], now, read_again), vec![Key::Move(Dir::Left)]);
        // From then on, no more reads; newer reports count as usual.
        assert_eq!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 0.), 13)], now, |_| unreachable!()), Vec::<Key>::new());
        assert_eq!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), 14)], now, |_| unreachable!()), vec![Key::Move(Dir::Right)]);
    }

    #[test]
    fn reports_queued_before_a_sticks_read_again_are_part_of_it() {
        let now = Instant::now();
        let axis = |code, value, stamp| at(Input::Axis(code, value), stamp);
        // Caught up at (0, 1); then X 0.9, X 0, Y 0.8 queue up before the
        // first is read. The axes read again show (0, 0.8): Down, where the
        // stick really points; the queued reports are skipped, so no Right.
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), left: Some((0., 1.)), ..Held::default() });
        let queued = [axis(AbsoluteAxisCode::ABS_X, 0.9, 11), axis(AbsoluteAxisCode::ABS_X, 0., 12), axis(AbsoluteAxisCode::ABS_Y, 0.8, 13)];
        let read_again = |_| Held { left: Some((0., 0.8)), taken: ms(14), ..Held::default() };
        assert_eq!(feed(&mut pad, queued, now, read_again), vec![Key::Move(Dir::Down)]);
    }

    #[test]
    fn a_release_after_a_sticks_read_again_stops_it() {
        let now = Instant::now();
        // Read again pointing right (Move, repeating); the stick is let go
        // just after the read. That release counts: nothing goes on.
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), steady: true, ..Held::default() });
        let read_again = |_| Held { left: Some((1., 0.)), taken: ms(12), steady: true, ..Held::default() };
        assert_eq!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), 11)], now, read_again), vec![Key::Move(Dir::Right)]);
        assert!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 0.), 13)], now, |_| unreachable!()).is_empty());
        assert!(pad.tick(now + ms(5_000)).is_empty());
    }

    #[test]
    fn a_sticks_cutoff_on_the_wall_clock_holds_for_a_second_at_most() {
        let now = Instant::now();
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), ..Held::default() });
        let read_again = |_| Held { left: Some((1., 0.)), taken: ms(100_000), ..Held::default() };
        assert_eq!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), 11)], now, read_again), vec![Key::Move(Dir::Right)]);
        // The clock went back: a release stamped "before" the read still
        // counts once the second is up.
        assert!(feed(&mut pad, [at(Input::Axis(AbsoluteAxisCode::ABS_X, 0.), 12)], now + ms(2_000), |_| unreachable!()).is_empty());
        assert!(pad.tick(now + ms(7_000)).is_empty());
    }

    #[test]
    fn on_the_monotonic_clock_older_events_are_skipped_however_late_they_are_read() {
        let now = Instant::now();
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(10), steady: true, ..Held::default() });
        // Read two seconds later (the reader was held up): still older.
        assert!(feed(&mut pad, [at(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, 1), 9)], now + ms(2_000), |_| unreachable!()).is_empty());
        assert_eq!(feed(&mut pad, [at(Input::Button(KeyCode::BTN_SOUTH, true), 11)], now + ms(2_000), |_| unreachable!()), vec![Key::Press]);
    }

    #[test]
    fn a_clock_set_back_holds_events_up_for_a_second_at_most() {
        let now = Instant::now();
        let mut pad = Pad::default();
        feed(&mut pad, [Raw::Dropped], now, |_| Held { taken: ms(100_000), ..Held::default() });
        // Stamped "before" the read because the clock went back: skipped at
        // first, but not for long.
        assert!(feed(&mut pad, [at(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, 1), 5)], now, |_| unreachable!()).is_empty());
        assert_eq!(feed(&mut pad, [at(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, -1), 6)], now + ms(2_000), |_| unreachable!()), vec![Key::Move(Dir::Left)]);
    }

    #[test]
    fn after_lost_events_nothing_held_goes_on() {
        let now = Instant::now();
        let mut pad = Pad::default();
        press(&mut pad, KeyCode::BTN_SELECT, now);
        press(&mut pad, KeyCode::BTN_TL, now);
        press(&mut pad, KeyCode::BTN_DPAD_RIGHT, now);
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), now);
        // Every release was lost; nothing is down now.
        pad.resync(&Held::default());
        assert!(pad.tick(now + ms(5_000)).is_empty() && pad.wait(now).is_none());
        // Select no longer counts: Start alone is Enter again.
        assert_eq!(press(&mut pad, KeyCode::BTN_START, now), None);
        assert_eq!(pad.input(Input::Button(KeyCode::BTN_START, false), now), Some(Key::Enter));
        // A stick moves again once both its axes have reported since.
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Y, 0.), now), Some(Key::Move(Dir::Right)));
        // What is still held stays held.
        let mut held = Pad::default();
        held.resync(&holding(&[KeyCode::BTN_SELECT]));
        assert_eq!(press(&mut held, KeyCode::BTN_START, now), Some(Key::Home));
        // A trigger let go during the drop toggles again on its next pull.
        let mut triggers = Pad::default();
        assert_eq!(triggers.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 1.), now), Some(Key::Shift));
        triggers.resync(&Held { triggers: [Some(-1.), None], ..Held::default() });
        assert_eq!(triggers.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 1.), now), Some(Key::Shift));
        // One still pulled stays latched: no second toggle.
        triggers.resync(&Held { triggers: [Some(1.), None], ..Held::default() });
        assert_eq!(triggers.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 0.9), now), None);
    }

    #[test]
    fn select_and_start_come_home_in_either_order() {
        let now = Instant::now();
        let release = |pad: &mut Pad, code| pad.input(Input::Button(code, false), now);
        let mut pad = Pad::default();
        assert_eq!(press(&mut pad, KeyCode::BTN_SELECT, now), None);
        assert_eq!(press(&mut pad, KeyCode::BTN_START, now), Some(Key::Home));
        assert_eq!(release(&mut pad, KeyCode::BTN_START), None);
        release(&mut pad, KeyCode::BTN_SELECT);
        // Start first: no Enter at all, not even on letting go.
        assert_eq!(press(&mut pad, KeyCode::BTN_START, now), None);
        assert_eq!(press(&mut pad, KeyCode::BTN_SELECT, now), Some(Key::Home));
        release(&mut pad, KeyCode::BTN_SELECT);
        assert_eq!(release(&mut pad, KeyCode::BTN_START), None);
        // Start alone is Enter, when it is let go.
        assert_eq!(press(&mut pad, KeyCode::BTN_START, now), None);
        assert_eq!(release(&mut pad, KeyCode::BTN_START), Some(Key::Enter));
        assert_eq!(press(&mut pad, KeyCode::BTN_SELECT, now), None);
        release(&mut pad, KeyCode::BTN_SELECT);
        // Start already held when the keyboard opened: Select makes the pair.
        let mut held = Pad { start: true, ..Pad::default() };
        assert_eq!(press(&mut held, KeyCode::BTN_SELECT, now), Some(Key::Home));
        assert_eq!(release(&mut held, KeyCode::BTN_START), None);
    }

    #[test]
    fn select_and_y_close() {
        let now = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(press(&mut pad, KeyCode::BTN_SELECT, now), None);
        assert_eq!(press(&mut pad, KeyCode::BTN_WEST, now), Some(Key::Close));
        pad.input(Input::Button(KeyCode::BTN_SELECT, false), now);
        assert_eq!(press(&mut pad, KeyCode::BTN_WEST, now), Some(Key::PreviousField));
    }

    #[test]
    fn select_and_b_is_the_mouse() {
        let now = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(press(&mut pad, KeyCode::BTN_SELECT, now), None);
        assert_eq!(press(&mut pad, KeyCode::BTN_EAST, now), Some(Key::Mouse));
        // X with Select is still the next field.
        assert_eq!(press(&mut pad, KeyCode::BTN_NORTH, now), Some(Key::NextField));
        pad.input(Input::Button(KeyCode::BTN_SELECT, false), now);
        assert_eq!(press(&mut pad, KeyCode::BTN_EAST, now), Some(Key::Back));
        // Select still held from the Select + Y that opened the keyboard.
        let mut held = Pad { select: true, ..Pad::default() };
        assert_eq!(press(&mut held, KeyCode::BTN_EAST, now), Some(Key::Mouse));
    }

    #[test]
    fn triggers_toggle_once_per_pull() {
        let now = Instant::now();
        let mut pad = Pad::default();
        // Analog: past halfway counts, once, until let go.
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, -0.2), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 0.4), now), Some(Key::Shift));
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 1.0), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, -1.0), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_RZ, 0.9), now), Some(Key::Alt));
        // A pad that sends a button and an axis for one pull toggles once.
        assert_eq!(press(&mut pad, KeyCode::BTN_TR2, now), None);
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_RZ, -1.0), now);
        pad.input(Input::Button(KeyCode::BTN_TR2, false), now);
        assert_eq!(press(&mut pad, KeyCode::BTN_TL2, now), Some(Key::Shift));
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, 1.0), now), None);
        pad.input(Input::Button(KeyCode::BTN_TL2, false), now);
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, -1.0), now);
        assert_eq!(press(&mut pad, KeyCode::BTN_TL2, now), Some(Key::Shift));
        pad.input(Input::Button(KeyCode::BTN_TL2, false), now);
        // Hovering around halfway counts once: it has to come back below a
        // third before the next pull.
        let mut pad = Pad::default();
        let pulls: Vec<_> = [0.1, 0.02, 0.1, -0.2, 0.05, -0.4, 0.1]
            .into_iter()
            .filter_map(|value| pad.input(Input::Axis(AbsoluteAxisCode::ABS_Z, value), now))
            .collect();
        assert_eq!(pulls, vec![Key::Shift, Key::Shift]);
    }

    #[test]
    fn sticks() {
        let now = Instant::now();
        let mut pad = Pad::default();
        // Left stick moves focus, once per tilt.
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 0.3), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 0.9), now), Some(Key::Move(Dir::Right)));
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 0.95), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 0.0), now), None);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_Y, -0.9), now), Some(Key::Move(Dir::Up)));
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_Y, 0.), now);
        // The right stick moves the text cursor.
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_RX, -0.9), now), Some(Key::Cursor(Dir::Left)));
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_RX, 0.), now);
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_RY, 0.9), now), Some(Key::Cursor(Dir::Down)));
    }

    #[test]
    fn hat_dpad() {
        let now = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(pad.input(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, -1), now), Some(Key::Move(Dir::Left)));
        assert_eq!(pad.input(Input::Hat(AbsoluteAxisCode::ABS_HAT0Y, 1), now), Some(Key::Move(Dir::Down)));
        // Centring the other axis does not end this hold.
        assert_eq!(pad.input(Input::Hat(AbsoluteAxisCode::ABS_HAT0X, 0), now), None);
        assert_eq!(pad.tick(now + ms(400)), vec![Key::Repeat(Dir::Down)]);
        pad.input(Input::Hat(AbsoluteAxisCode::ABS_HAT0Y, 0), now + ms(410));
        assert_eq!(pad.tick(now + ms(500)), vec![]);
    }

    #[test]
    fn movement_repeats_after_400_then_every_70() {
        let t0 = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(press(&mut pad, KeyCode::BTN_DPAD_RIGHT, t0), Some(Key::Move(Dir::Right)));
        assert_eq!(pad.wait(t0), Some(ms(400)));
        assert_eq!(pad.tick(t0 + ms(399)), vec![]);
        assert_eq!(pad.tick(t0 + ms(400)), vec![Key::Repeat(Dir::Right)]);
        assert_eq!(pad.tick(t0 + ms(469)), vec![]);
        assert_eq!(pad.tick(t0 + ms(470)), vec![Key::Repeat(Dir::Right)]);
        assert_eq!(pad.wait(t0 + ms(470)), Some(ms(70)));
        pad.input(Input::Button(KeyCode::BTN_DPAD_RIGHT, false), t0 + ms(500));
        assert_eq!(pad.tick(t0 + ms(1000)), vec![]);
        assert_eq!(pad.wait(t0 + ms(1000)), None);
        // The left stick repeats the same way.
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_Y, 1.), t0);
        assert_eq!(pad.tick(t0 + ms(400)), vec![Key::Repeat(Dir::Down)]);
        assert_eq!(pad.tick(t0 + ms(470)), vec![Key::Repeat(Dir::Down)]);
    }

    #[test]
    fn backspace_repeats_after_600_then_every_90() {
        let t0 = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(press(&mut pad, KeyCode::BTN_TL, t0), Some(Key::Backspace));
        assert_eq!(pad.tick(t0 + ms(599)), vec![]);
        assert_eq!(pad.tick(t0 + ms(600)), vec![Key::Backspace]);
        assert_eq!(pad.tick(t0 + ms(689)), vec![]);
        assert_eq!(pad.tick(t0 + ms(690)), vec![Key::Backspace]);
        pad.input(Input::Button(KeyCode::BTN_TL, false), t0 + ms(700));
        assert_eq!(pad.tick(t0 + ms(2000)), vec![]);
    }

    #[test]
    fn cursor_repeats_like_movement() {
        let t0 = Instant::now();
        let mut pad = Pad::default();
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_RX, 1.), t0);
        assert_eq!(pad.tick(t0 + ms(400)), vec![Key::Cursor(Dir::Right)]);
        assert_eq!(pad.tick(t0 + ms(470)), vec![Key::Cursor(Dir::Right)]);
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_RX, 0.), t0 + ms(480));
        assert_eq!(pad.tick(t0 + ms(1000)), vec![]);
    }

    #[test]
    fn a_late_wake_up_sends_one_repeat_not_a_burst() {
        let t0 = Instant::now();
        let mut held = Repeat::new(Key::Backspace, t0, DELETE_REPEAT);
        assert_eq!(held.tick(t0 + ms(2000)), Some(Key::Backspace));
        assert_eq!(held.tick(t0 + ms(2000)), None);
        assert_eq!(held.wait(t0 + ms(2000)), ms(90));
    }

    #[test]
    fn pressing_a_stops_a_held_direction() {
        let t0 = Instant::now();
        let mut pad = Pad::default();
        press(&mut pad, KeyCode::BTN_DPAD_RIGHT, t0);
        press(&mut pad, KeyCode::BTN_SOUTH, t0 + ms(100));
        assert_eq!(pad.tick(t0 + ms(1000)), vec![]);
        // A stick still tilted does not start moving again on its own.
        pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 1.), t0);
        press(&mut pad, KeyCode::BTN_SOUTH, t0 + ms(100));
        assert_eq!(pad.input(Input::Axis(AbsoluteAxisCode::ABS_X, 0.98), t0 + ms(200)), None);
        assert_eq!(pad.tick(t0 + ms(1000)), vec![]);
    }

    #[test]
    fn releasing_another_direction_keeps_the_hold() {
        let t0 = Instant::now();
        let mut pad = Pad::default();
        press(&mut pad, KeyCode::BTN_DPAD_LEFT, t0);
        press(&mut pad, KeyCode::BTN_DPAD_DOWN, t0);
        pad.input(Input::Button(KeyCode::BTN_DPAD_LEFT, false), t0);
        assert_eq!(pad.tick(t0 + ms(400)), vec![Key::Repeat(Dir::Down)]);
    }
}
