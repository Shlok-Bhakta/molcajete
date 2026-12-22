//! The TV this machine is plugged into, driven over the home network
//! (`samsung.rs` says how): turned on when a controller connects or a
//! button is pressed while it is off, turned off from quick settings or
//! when this machine goes to sleep, and its own volume read and set from
//! Settings' TV section.
//!
//! One thread (`tv`) owns it all. It looks at the TV every few seconds (a
//! small HTTP answer), takes what is asked of it in order, and publishes
//! what it knows as a `Status` that the interface reads when it draws.
//!
//! The pairing (the TV's address, its hardware address and the token it
//! gave when "Allow" was pressed) is kept in
//! `~/.local/state/molcajete/tv.json`, readable by this user only, and
//! never shown or logged.
//!
//! The power button is the only way to turn it on or off, and it toggles,
//! so it is pressed only after looking: off only when the TV says it is on,
//! on only when it says standby, and never twice within `TOGGLE_REST` (the
//! TV says "on" for a moment after it was turned off).
//!
//! Turned on by a controller, the TV is also switched to this machine's
//! input (`KEY_HDMI<n>`), since it comes back on whatever it showed last.
//! Which input that is comes from the TV itself: the EDID it gives each
//! input holds that input's HDMI-CEC address, whose first digit is the
//! input's number.
//!
//! The TV is never turned off for having been left alone: this machine
//! cannot tell which of the TV's inputs is showing, and the TV may be
//! showing something else. The one exception is a TV a controller turned
//! on with nothing pressed after (`UNATTENDED`): a controller that woke up
//! in a bag, or a button held down in one, must not leave the TV on all
//! night.
//!
//! A test copy leaves the TV alone unless `MOLCAJETE_TEST_TV=1`.

pub mod samsung;
pub(crate) use samsung::{base64, read_frame};

use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

/// How often the TV is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// More often while its volume is on screen, or just after a change.
const LOOK_SOON: Duration = Duration::from_secs(2);
/// No power press within this long of the last one.
const TOGGLE_REST: Duration = Duration::from_secs(10);
/// A TV a controller turned on, with nothing pressed since, goes off again
/// after this long.
const UNATTENDED: Duration = Duration::from_secs(5 * 60);
/// Controllers connecting this soon after start, or after this machine
/// woke, are the ones that were already there coming back, not someone
/// arriving. (A press still counts.)
const SETTLING: Duration = Duration::from_secs(20);
const AFTER_WAKING: Duration = Duration::from_secs(30);
/// After the TV was turned off for this machine going to sleep, no press
/// turns it on for this long (of the wall clock, which goes on while
/// asleep): a press as it goes to sleep must not bring the TV back.
const GOING_TO_SLEEP: Duration = Duration::from_secs(30);
/// After pressing power to turn it on, not again until the TV says it is
/// on or this long has passed: one that boots slowly still says standby.
const ON_SETTLE: Duration = Duration::from_secs(45);
/// How long turning it off keeps trying: it waits out `TOGGLE_REST`, a TV
/// still booting from a press just before, and a failed look. Longer when
/// our press to turn it on was just now (`off_patience`).
const OFF_PATIENCE: Duration = Duration::from_secs(16);
/// The TV says "on" with its UPnP side quiet for a moment after its own
/// remote turned it off. Quiet for longer than this, it is on all the same
/// (its UPnP side slow to start, or turned off).
const QUIET_ON: Duration = Duration::from_secs(6);
/// How long going to sleep waits for the TV: the longest `off_patience`
/// and one more slow round with it.
pub const SLEEP_WAIT: Duration = Duration::from_secs(70);
/// A TV turned on by a controller is switched to this machine's input once
/// it says it is on, if that is within this long.
const SWITCH_WITHIN: Duration = Duration::from_secs(30);
/// Failed looks in a row before the TV counts as gone from the network.
const AWAY_AFTER: u32 = 2;

/// What the TV is doing, as last seen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Power {
    /// Not looked at yet, or no TV paired.
    #[default]
    Unknown,
    On,
    /// Off, but listening: the power button turns it on.
    Standby,
    /// Not answering: off and not listening, or off the network.
    Away,
}

/// What the interface shows about the TV.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Whether this machine runs the TV at all (not in a test copy).
    pub running: bool,
    /// The paired TV's name ("65" OLED") and model; none when not paired.
    pub paired: Option<(String, String)>,
    pub power: Power,
    /// Its own volume, 0 to 100, and mute, while it is on and they are wanted.
    pub volume: Option<(u8, bool)>,
    /// Something going on: "Press Allow on the TV", "Looking for the TV…".
    pub busy: Option<String>,
}

/// What can be asked of the TV.
#[derive(Debug)]
pub enum Ask {
    /// Turn it off; says whether it is off, if anyone waits.
    TurnOff(Option<Sender<bool>>),
    Volume(u8),
    Mute(bool),
    /// Find the TV and ask it to allow this machine; says how it went.
    Pair(Sender<Result<String, String>>),
    Forget,
    /// A controller connected (`true`) or a button was pressed.
    Pad(bool),
}

/// The pairing, as kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    pub ip: IpAddr,
    #[serde(default)]
    pub mac: Option<String>,
    pub token: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub model: String,
}

static ASKS: OnceLock<Mutex<Sender<Ask>>> = OnceLock::new();
static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();
/// Bumped whenever `STATUS` changes, so a drawing knows to look.
static CHANGES: AtomicU64 = AtomicU64::new(0);
/// Whether something on screen shows the volume (Settings' TV section).
static WANT_VOLUME: AtomicBool = AtomicBool::new(false);
/// The two choices, as Settings last saved them (`settings::prefs`).
static WAKE: AtomicBool = AtomicBool::new(true);
static WITH_SLEEP: AtomicBool = AtomicBool::new(true);

/// Whether this copy may drive the TV.
fn allowed() -> bool {
    !cfg!(test) && (!crate::test_copy() || std::env::var_os("MOLCAJETE_TEST_TV").is_some_and(|value| value == "1"))
}

/// Starts the thread, once. In a test copy (without `MOLCAJETE_TEST_TV`)
/// nothing starts and the TV's rows say it is not run from here.
pub fn start() {
    if !allowed() || ASKS.get().is_some() {
        return;
    }
    let (send, receive) = mpsc::channel();
    if ASKS.set(Mutex::new(send)).is_err() {
        return;
    }
    publish(|status| status.running = true);
    let _ = std::thread::Builder::new().name("tv".into()).spawn(move || Tv::new().run(receive));
}

/// Asks the TV thread for something; nothing happens when it is not running.
pub fn ask(ask: Ask) {
    if let Some(asks) = ASKS.get() {
        let _ = asks.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).send(ask);
    } else if crate::dry_launch() && matches!(ask, Ask::TurnOff(_)) {
        eprintln!("molcajete: would turn the TV off");
    }
}

/// Turns the TV off and waits until that has been tried, at most `limit`.
/// For going to sleep: the TV goes first, while the network is still up.
/// True once it is off, or when there is nothing to turn off.
pub fn turn_off_and_wait(limit: Duration) -> bool {
    if !with_sleep() || ASKS.get().is_none() {
        return true;
    }
    let (done, wait) = mpsc::channel();
    ask(Ask::TurnOff(Some(done)));
    let off = wait.recv_timeout(limit).unwrap_or(false);
    if !off {
        eprintln!("molcajete: tv: could not turn the TV off before going to sleep");
    }
    off
}

pub fn status() -> Status {
    STATUS.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// A number that changes whenever `status()` does.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

/// Whether the TV is paired and this machine runs it: its rows show.
/// A test copy never runs one, but can show what it would be like
/// (`MOLCAJETE_PREVIEW_TV`).
pub fn paired() -> bool {
    let status = status();
    (status.running && status.paired.is_some()) || preview().is_some()
}

/// Whether the TV this machine runs is off, as far as it can tell: one that
/// has gone from the network may still be on.
pub fn off() -> bool {
    matches!(power(), Power::Standby | Power::Away)
}

/// What the TV this machine runs is doing.
pub fn power() -> Power {
    if let Some(preview) = preview() {
        return if preview == "off" { Power::Standby } else { Power::On };
    }
    let status = status();
    if status.running && status.paired.is_some() { status.power } else { Power::Unknown }
}

/// A TV made up for a test copy (`MOLCAJETE_PREVIEW_TV`): `off`, or a file
/// that says so or not, to turn it off and on.
fn preview() -> Option<String> {
    let preview = std::env::var("MOLCAJETE_PREVIEW_TV").ok().filter(|_| crate::test_copy())?;
    if !preview.starts_with('/') {
        return Some(preview);
    }
    Some(std::fs::read_to_string(preview).unwrap_or_default().trim().to_string())
}

/// Settings' TV section is up and shows the volume: it is read often.
pub fn want_volume(want: bool) {
    WANT_VOLUME.store(want, Ordering::Relaxed);
}

pub fn wakes() -> bool {
    WAKE.load(Ordering::Relaxed)
}

pub fn with_sleep() -> bool {
    WITH_SLEEP.load(Ordering::Relaxed)
}

/// The choices from Settings (`settings::prefs`), at start and when changed.
pub fn set_choices(wake: bool, with_sleep: bool) {
    WAKE.store(wake, Ordering::Relaxed);
    WITH_SLEEP.store(with_sleep, Ordering::Relaxed);
}

fn publish(change: impl FnOnce(&mut Status)) {
    let mut status = STATUS.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let before = status.clone();
    change(&mut status);
    if *status != before {
        CHANGES.fetch_add(1, Ordering::Relaxed);
    }
}

fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MOLCAJETE_TV_FILE") {
        return Some(PathBuf::from(path));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))?;
    Some(state.join("molcajete/tv.json"))
}

pub fn parse_paired(text: &str) -> Option<Paired> {
    let paired: Paired = serde_json::from_str(text).ok()?;
    (!paired.token.is_empty() && paired.token.len() < 256).then_some(paired)
}

fn load() -> Option<Paired> {
    // Bounded: a damaged file could be anything.
    let path = path()?;
    if std::fs::metadata(&path).ok()?.len() > 64 * 1024 {
        return None;
    }
    parse_paired(&std::fs::read_to_string(path).ok()?)
}

fn save(paired: &Paired) -> Result<(), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = path().ok_or("No home folder")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(paired).map_err(|error| error.to_string())?;
    crate::library::write_atomic(&path, |temp| {
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(temp)?;
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
    })
    .map_err(|error| error.to_string())
}

/// Which of the TV's HDMI inputs this machine is plugged into, from the
/// EDID of the connected HDMI output.
fn hdmi_input() -> Option<u8> {
    let outputs = std::fs::read_dir("/sys/class/drm").ok()?;
    outputs.flatten().map(|entry| entry.path()).filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().contains("-HDMI-"))).find_map(|path| {
        let connected = std::fs::read_to_string(path.join("status")).ok()?.trim() == "connected";
        if !connected {
            return None;
        }
        let edid = std::fs::read(path.join("edid")).ok()?;
        edid_input(&edid)
    })
}

/// The input number from an EDID: the first digit of the HDMI-CEC physical
/// address in its HDMI vendor block (`4.0.0.0` is input 4).
pub(crate) fn edid_input(edid: &[u8]) -> Option<u8> {
    edid.as_chunks::<128>().0.iter().skip(1).filter(|block| block[0] == 0x02).find_map(|block| {
        // Data blocks run from byte 4 to where the detailed timings start.
        let end = (block[2] as usize).clamp(4, 127);
        let mut at = 4;
        while at < end {
            let (tag, len) = (block[at] >> 5, (block[at] & 0x1F) as usize);
            let data = block.get(at + 1..(at + 1 + len).min(127))?;
            // Vendor-specific, with HDMI Licensing's id (00-0C-03, little-endian).
            if tag == 3 && data.len() >= 5 && data[..3] == [0x03, 0x0C, 0x00] {
                let input = data[3] >> 4;
                return (1..=4).contains(&input).then_some(input);
            }
            at += len + 1;
        }
        None
    })
}

/// What a fresh look found, for deciding on the power button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    /// The TV's own answer, just now (none when it did not answer).
    pub said: Option<bool>,
    /// Whether its UPnP side answered: only while the screen is really on
    /// (it says "on" for a moment after its own remote turned it off).
    pub screen: bool,
}

/// Whether to press power to turn the TV on: it said standby just now,
/// its screen is not up, and no press of ours is still settling.
pub(crate) fn may_turn_on(seen: Seen, since_toggle: Option<Duration>, since_on_press: Option<Duration>) -> bool {
    seen.said == Some(false)
        && !seen.screen
        && since_toggle.is_none_or(|since| since >= TOGGLE_REST)
        && since_on_press.is_none_or(|since| since >= ON_SETTLE)
}

/// Whether to press power to turn the TV off: it said on just now and its
/// screen answers, and the last press was a while ago.
pub(crate) fn may_turn_off(seen: Seen, since_toggle: Option<Duration>) -> bool {
    seen.said == Some(true) && seen.screen && since_toggle.is_none_or(|since| since >= TOGGLE_REST)
}

/// Whether the TV is already off, so there is nothing to turn off: it says
/// standby and no press of ours to turn it on may still be bringing it up.
pub(crate) fn already_off(seen: Seen, since_on_press: Option<Duration>) -> bool {
    seen.said == Some(false) && !seen.screen && since_on_press.is_none_or(|since| since >= ON_SETTLE)
}

/// The stretch of close looks that found the TV "on" with its UPnP side
/// quiet: only looks one after another count (a gap starts it again), so a
/// quiet look long ago never makes a TV just turned off by its remote look
/// as if it had been on and quiet for a while.
pub(crate) fn quiet_stretch(stretch: Option<(Instant, Instant)>, quiet: bool, now: Instant) -> Option<(Instant, Instant)> {
    if !quiet {
        return None;
    }
    match stretch {
        Some((since, last)) if now.duration_since(last) <= Duration::from_secs(3) => Some((since, now)),
        _ => Some((now, now)),
    }
}

/// How long this machine has spent asleep since it started: the boot clock
/// goes on while asleep, the monotonic one does not.
fn asleep_so_far() -> Duration {
    let clock = |id| {
        let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(id, &mut time) };
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    };
    clock(libc::CLOCK_BOOTTIME).saturating_sub(clock(libc::CLOCK_MONOTONIC))
}

/// Where a controller's waking of the TV is kept until a press, so the
/// five-minute check outlives a restart of the home screen. In the runtime
/// folder: a reboot forgets it, as it should.
fn woken_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("molcajete-tv-woken"))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Whether a TV a controller turned on has been left alone long enough to
/// go off again.
pub(crate) fn left_alone(woke_unattended: Option<Instant>, power: Power, now: Instant) -> bool {
    power == Power::On && woke_unattended.is_some_and(|at| now.duration_since(at) >= UNATTENDED)
}

struct Tv {
    paired: Option<Paired>,
    power: Power,
    failures: u32,
    toggled: Option<Instant>,
    /// Our last press to turn it on, until the TV says it is on.
    pressed_on: Option<Instant>,
    /// Since when close looks have found it saying "on" with its UPnP side
    /// quiet (`QUIET_ON`), and when the last of them was.
    quiet_on: Option<(Instant, Instant)>,
    /// When a controller connecting turned the TV on, until a press.
    woke_unattended: Option<Instant>,
    started: Instant,
    /// Time asleep as last seen, and when this machine last woke.
    asleep: Duration,
    woke: Option<Instant>,
    /// When the TV was turned off for this machine going to sleep (unix
    /// seconds: the wall clock goes on while asleep).
    going_to_sleep: Option<u64>,
    /// A volume asked for and not yet set.
    volume: Option<u8>,
    /// Turned on by a controller: switch to this machine's input once it is
    /// up, until then.
    switch_input: Option<Instant>,
    look_soon_until: Instant,
}

impl Tv {
    fn new() -> Tv {
        let paired = load();
        let now = Instant::now();
        if let Some(paired) = &paired {
            let (name, model) = (paired.name.clone(), paired.model.clone());
            publish(|status| status.paired = Some((name, model)));
        }
        // A waking with no press since, from before a restart: its five
        // minutes go on from when it was.
        let woke_unattended = woken_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(|at| now.checked_sub(Duration::from_secs(unix_now().saturating_sub(at)).min(UNATTENDED)).unwrap_or(now));
        Tv {
            paired,
            power: Power::Unknown,
            failures: 0,
            toggled: None,
            pressed_on: None,
            quiet_on: None,
            woke_unattended,
            started: now,
            asleep: asleep_so_far(),
            woke: None,
            going_to_sleep: None,
            volume: None,
            switch_input: None,
            look_soon_until: now,
        }
    }

    /// Notices this machine having slept since the last time.
    fn notice_waking(&mut self) {
        let asleep = asleep_so_far();
        if asleep > self.asleep + Duration::from_secs(2) {
            self.woke = Some(Instant::now());
        }
        self.asleep = asleep;
    }

    fn mark_unattended(&mut self, at: Option<Instant>) {
        self.woke_unattended = at;
        let Some(path) = woken_path() else { return };
        match at {
            Some(_) => {
                let _ = std::fs::write(path, unix_now().to_string());
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn run(mut self, asks: mpsc::Receiver<Ask>) {
        let mut looked = Instant::now() - LOOK_EVERY;
        loop {
            let every = if WANT_VOLUME.load(Ordering::Relaxed) || Instant::now() < self.look_soon_until { LOOK_SOON } else { LOOK_EVERY };
            let wait = every.saturating_sub(looked.elapsed());
            match asks.recv_timeout(wait) {
                Ok(ask) => {
                    // Everything waiting is taken at once: a held direction
                    // on the volume sets only the last of its steps.
                    let mut waiting = vec![ask];
                    waiting.extend(asks.try_iter());
                    for ask in waiting {
                        self.take(ask);
                    }
                    self.set_volume();
                }
                Err(RecvTimeoutError::Timeout) => {
                    looked = Instant::now();
                    self.notice_waking();
                    let seen = self.look();
                    self.switch_input();
                    // Off by other means: nothing left to watch for.
                    if self.woke_unattended.is_some() && already_off(seen, self.pressed_on.map(|at| at.elapsed())) {
                        self.mark_unattended(None);
                    }
                    if left_alone(self.woke_unattended, self.power, Instant::now()) {
                        eprintln!("molcajete: tv: turned on by a controller and left alone, turning it off");
                        // Tried again at the next look until it is off.
                        if self.turn_off(Duration::ZERO) {
                            self.mark_unattended(None);
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn ip(&self) -> Option<IpAddr> {
        self.paired.as_ref().map(|paired| paired.ip)
    }

    /// Looks at the TV: on, standby or away, and its volume when wanted.
    /// Says what this look itself found, for the power button.
    fn look(&mut self) -> Seen {
        let Some(ip) = self.ip() else {
            publish(|status| status.power = Power::Unknown);
            return Seen { said: None, screen: false };
        };
        let said = match samsung::device(ip) {
            Ok(device) => {
                self.failures = 0;
                // Turned on by its own remote (off before, no press of ours):
                // a controller's waking from before is not this, and the
                // five minutes must not turn it off.
                if device.on && matches!(self.power, Power::Standby | Power::Away) && self.pressed_on.is_none() && self.woke_unattended.is_some() {
                    self.mark_unattended(None);
                }
                self.power = if device.on { Power::On } else { Power::Standby };
                if device.on {
                    self.pressed_on = None;
                }
                Some(device.on)
            }
            Err(_) => {
                self.failures += 1;
                if self.failures >= AWAY_AFTER {
                    self.power = Power::Away;
                }
                None
            }
        };
        let volume = if self.power == Power::On && WANT_VOLUME.load(Ordering::Relaxed) { samsung::volume(ip).ok() } else { None };
        let power = self.power;
        publish(|status| {
            status.power = power;
            // Kept while a read fails once: the slider does not flicker.
            if volume.is_some() || power != Power::On || !WANT_VOLUME.load(Ordering::Relaxed) {
                status.volume = volume;
            }
        });
        Seen { said, screen: volume.is_some() }
    }

    /// `look`, and when the TV answered, whether its screen is really up
    /// (its UPnP side answers only then): before the power button.
    fn look_closely(&mut self) -> Seen {
        let mut seen = self.look();
        if let Some(ip) = self.ip()
            && seen.said.is_some()
            && !seen.screen
        {
            seen.screen = samsung::screen_on(ip);
        }
        let quiet = seen.said == Some(true) && !seen.screen;
        self.quiet_on = quiet_stretch(self.quiet_on, quiet, Instant::now());
        // On, with its UPnP side quiet for too long to be a TV going off:
        // on all the same.
        if quiet && self.quiet_on.is_some_and(|(since, _)| since.elapsed() >= QUIET_ON) {
            seen.screen = true;
        }
        seen
    }

    /// How long a turn-off keeps trying: long enough for a TV our press is
    /// still bringing up to say so and be pressed off.
    fn off_patience(&self) -> Duration {
        let booting = self.pressed_on.or(self.toggled).map(|at| at.elapsed()).filter(|since| *since < ON_SETTLE);
        booting.map_or(OFF_PATIENCE, |since| OFF_PATIENCE.max(ON_SETTLE - since + Duration::from_secs(5)))
    }

    fn take(&mut self, ask: Ask) {
        match ask {
            Ask::TurnOff(done) => {
                // For going to sleep: no press brings it back meanwhile.
                if done.is_some() {
                    self.going_to_sleep = Some(unix_now());
                }
                let off = self.turn_off(self.off_patience());
                if off {
                    self.mark_unattended(None);
                }
                if let Some(done) = done {
                    let _ = done.send(off);
                }
            }
            Ask::Volume(level) => self.volume = Some(level),
            Ask::Mute(muted) => {
                if let Some(ip) = self.ip()
                    && self.power == Power::On
                {
                    if let Err(error) = samsung::set_mute(ip, muted) {
                        eprintln!("molcajete: tv: could not mute: {error}");
                    }
                    publish(|status| {
                        if let Some((_, was)) = status.volume.as_mut() {
                            *was = muted;
                        }
                    });
                    self.look_soon_until = Instant::now() + Duration::from_secs(4);
                }
            }
            Ask::Pair(answer) => {
                let _ = answer.send(self.pair());
            }
            Ask::Forget => {
                if let Some(path) = path() {
                    let _ = std::fs::remove_file(path);
                }
                self.paired = None;
                self.power = Power::Unknown;
                publish(|status| {
                    status.paired = None;
                    status.power = Power::Unknown;
                    status.volume = None;
                });
            }
            Ask::Pad(connected) => {
                self.notice_waking();
                if !connected && self.woke_unattended.is_some() {
                    self.mark_unattended(None);
                }
                // Going to sleep: a press on the way must not bring it back.
                if self.going_to_sleep.is_some_and(|at| unix_now().saturating_sub(at) < GOING_TO_SLEEP.as_secs()) {
                    return;
                }
                // The controllers already there when the home screen started,
                // or coming back as this machine wakes, say they connected:
                // nobody arrived.
                if connected && (self.started.elapsed() < SETTLING || self.woke.is_some_and(|at| at.elapsed() < AFTER_WAKING)) {
                    return;
                }
                if wakes() {
                    self.turn_on();
                }
            }
        }
    }

    /// The power button, if the TV is off and was not just pressed. Looked
    /// at first: what was seen a few seconds ago may have changed.
    /// Watched for five minutes after (`UNATTENDED`): the next press says
    /// someone is there.
    fn turn_on(&mut self) {
        let Some(paired) = self.paired.clone() else { return };
        let rested = |tv: &Tv| tv.toggled.is_none_or(|at| at.elapsed() >= TOGGLE_REST) && tv.pressed_on.is_none_or(|at| at.elapsed() >= ON_SETTLE);
        // Seen on a moment ago, or a press still settling: nothing to do,
        // without asking the TV at every press.
        if self.power == Power::On || self.power == Power::Unknown || !rested(self) {
            return;
        }
        let seen = self.look_closely();
        if may_turn_on(seen, self.toggled.map(|at| at.elapsed()), self.pressed_on.map(|at| at.elapsed())) {
            self.toggled = Some(Instant::now());
            match samsung::press(paired.ip, &paired.token, "KEY_POWER") {
                Ok(token) => {
                    eprintln!("molcajete: tv: turned on");
                    self.pressed_on = Some(Instant::now());
                    self.mark_unattended(Some(Instant::now()));
                    self.switch_input = Some(Instant::now() + SWITCH_WITHIN);
                    self.keep_token(token);
                }
                Err(error) => eprintln!("molcajete: tv: could not turn on: {error}"),
            }
            self.look_soon_until = Instant::now() + Duration::from_secs(10);
        } else if seen.said.is_none()
            && self.power == Power::Away
            && let Some(mac) = &paired.mac
        {
            // Not listening: Wake-on-LAN is the only thing left to try.
            self.toggled = Some(Instant::now());
            samsung::wake(mac, paired.ip);
            self.mark_unattended(Some(Instant::now()));
            self.look_soon_until = Instant::now() + Duration::from_secs(10);
        }
    }

    /// Once a TV a controller turned on is up: its input for this machine.
    fn switch_input(&mut self) {
        let Some(until) = self.switch_input else { return };
        if Instant::now() >= until {
            self.switch_input = None;
            return;
        }
        if self.power != Power::On {
            return;
        }
        self.switch_input = None;
        let Some(paired) = self.paired.clone() else { return };
        let Some(input) = hdmi_input() else { return };
        // A moment for the TV to take buttons after it says it is on.
        std::thread::sleep(Duration::from_secs(2));
        match samsung::press(paired.ip, &paired.token, &format!("KEY_HDMI{input}")) {
            Ok(token) => {
                eprintln!("molcajete: tv: switched to HDMI {input}");
                self.keep_token(token);
            }
            Err(error) => eprintln!("molcajete: tv: could not switch to HDMI {input}: {error}"),
        }
    }

    /// The power button, once a fresh look says the TV is on and the last
    /// press was a while ago. Keeps trying for up to `patience`: through
    /// `TOGGLE_REST`, a TV still coming up from a press of ours, a failed
    /// look. True once it is off (pressed, or found off).
    fn turn_off(&mut self, patience: Duration) -> bool {
        let Some(paired) = self.paired.clone() else { return false };
        let until = Instant::now() + patience;
        loop {
            let seen = self.look_closely();
            if may_turn_off(seen, self.toggled.map(|at| at.elapsed())) {
                self.toggled = Some(Instant::now());
                match samsung::press(paired.ip, &paired.token, "KEY_POWER") {
                    Ok(token) => {
                        eprintln!("molcajete: tv: turned off");
                        self.keep_token(token);
                        self.pressed_on = None;
                        self.switch_input = None;
                        // Seen as standby at once, not "on" for the next few seconds.
                        self.power = Power::Standby;
                        publish(|status| {
                            status.power = Power::Standby;
                            status.volume = None;
                        });
                        self.look_soon_until = Instant::now() + Duration::from_secs(10);
                        return true;
                    }
                    Err(error) => eprintln!("molcajete: tv: could not turn off: {error}"),
                }
            } else if already_off(seen, self.pressed_on.map(|at| at.elapsed())) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn set_volume(&mut self) {
        let Some(level) = self.volume.take() else { return };
        let Some(ip) = self.ip() else { return };
        if self.power != Power::On {
            return;
        }
        match samsung::set_volume(ip, level) {
            Ok(()) => publish(|status| {
                if let Some((was, _)) = status.volume.as_mut() {
                    *was = level;
                }
            }),
            Err(error) => eprintln!("molcajete: tv: could not set the volume: {error}"),
        }
        self.look_soon_until = Instant::now() + Duration::from_secs(4);
    }

    /// The TV can hand out a new token on a connection: the next one needs it.
    fn keep_token(&mut self, token: Option<String>) {
        let Some(token) = token else { return };
        let Some(paired) = self.paired.as_mut() else { return };
        if paired.token != token {
            paired.token = token;
            let paired = paired.clone();
            if let Err(error) = save(&paired) {
                eprintln!("molcajete: tv: could not keep the TV's new token: {error}");
            }
        }
    }

    /// Finds the TV (the one paired before, else the first that answers)
    /// and asks it to allow this machine.
    fn pair(&mut self) -> Result<String, String> {
        publish(|status| status.busy = Some("Looking for the TV…".into()));
        let result = self.pair_inner();
        publish(|status| status.busy = None);
        result
    }

    fn pair_inner(&mut self) -> Result<String, String> {
        let known = self.ip().and_then(|ip| samsung::device(ip).ok().map(|device| (ip, device)));
        let (ip, device) = match known {
            Some(found) => found,
            None => samsung::discover(Duration::from_secs(3)).into_iter().next().ok_or("No Samsung TV answered on the network. Is it on?")?,
        };
        if !device.on {
            return Err("Turn the TV on first: it asks on its screen".into());
        }
        publish(|status| status.busy = Some("Choose Allow on the TV, with its remote".into()));
        let token = samsung::pair(ip)?;
        let paired = Paired { ip, mac: samsung::hardware_address(ip), token, name: device.name.clone(), model: device.model.clone() };
        save(&paired)?;
        self.paired = Some(paired);
        self.power = Power::On;
        let (name, model) = (device.name.clone(), device.model);
        publish(|status| {
            status.paired = Some((name, model));
            status.power = Power::On;
        });
        Ok(format!("Connected to {}", if device.name.is_empty() { "the TV".to_string() } else { device.name }))
    }
}

#[cfg(test)]
mod tests;
