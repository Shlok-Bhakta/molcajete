//! Mice and keyboards plugged in, trackpads and phones' among them, as far
//! as the whole session goes: whether a mouse is being moved, and the few
//! keys that mean the same whatever is in front (volume, mute, play, home,
//! the Windows key on its own).
//!
//! The TV's session draws no pointer, since hardly anything there has a use
//! for one; this is how the home screen knows to have it drawn
//! (home/mouse.rs). The mouse the controller becomes is not among them: its
//! pointer is drawn by cursor.rs.
//!
//! Read straight from the kernel, as controllers are, so no app in front can
//! keep them. A mouse says a thousand times a second that it moved: it is
//! asked four times at most.

use std::{
    collections::BTreeMap,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode, RelativeAxisCode};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

const DEVICES: &str = "/dev/input";
/// How long a mouse that moved is not looked at again.
const REST: Duration = Duration::from_millis(250);
/// The Windows key let go within this, and nothing pressed with it, was
/// pressed for itself.
const TAP: Duration = Duration::from_millis(600);

/// A key held down says so 30 times a second: heard as often as a button.
const EVERY: Duration = Duration::from_millis(90);

/// What was done.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plugged {
    Moved,
    /// The Windows key alone, or a key for it.
    Home,
    Volume { up: bool },
    Mute,
    /// Play or pause.
    Play,
}

/// The keys that are not only the front app's.
const KEYS: [KeyCode; 7] = [KeyCode::KEY_LEFTMETA, KeyCode::KEY_RIGHTMETA, KeyCode::KEY_HOMEPAGE, KeyCode::KEY_VOLUMEUP, KeyCode::KEY_VOLUMEDOWN, KeyCode::KEY_MUTE, KeyCode::KEY_PLAYPAUSE];

/// What the keys pressed so far come to.
#[derive(Default)]
struct Keys {
    /// The Windows key, down with nothing pressed since.
    alone: Option<Instant>,
    /// When the volume last changed.
    turned: Option<Instant>,
}

impl Keys {
    /// `value` is 1 as a key goes down, 2 while it repeats and 0 as it is
    /// let go.
    fn press(&mut self, key: KeyCode, value: i32, now: Instant) -> Option<Plugged> {
        let windows = matches!(key, KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA);
        match value {
            0 if windows => return self.alone.take().filter(|at| now.duration_since(*at) < TAP).map(|_| Plugged::Home),
            0 => return None,
            1 if windows => self.alone = Some(now),
            _ if windows => {}
            // The start of a shortcut.
            _ => self.alone = None,
        }
        match key {
            KeyCode::KEY_VOLUMEUP | KeyCode::KEY_VOLUMEDOWN if value == 1 || self.turned.is_none_or(|at| now.duration_since(at) >= EVERY) => {
                self.turned = Some(now);
                Some(Plugged::Volume { up: key == KeyCode::KEY_VOLUMEUP })
            }
            _ if value != 1 => None,
            KeyCode::KEY_MUTE => Some(Plugged::Mute),
            KeyCode::KEY_PLAYPAUSE => Some(Plugged::Play),
            KeyCode::KEY_HOMEPAGE => Some(Plugged::Home),
            _ => None,
        }
    }
}

/// One of them, open.
struct Open {
    device: Device,
    /// It moved: not looked at until then.
    rests: Option<Instant>,
}

/// Each thing done, as it is done.
pub fn watch() -> UnboundedReceiver<Plugged> {
    let (send, receive) = unbounded();
    if let Err(error) = std::thread::Builder::new().name("plugged".into()).spawn(move || follow(&send)) {
        eprintln!("molcajete: could not start the thread for mice and keyboards: {error}");
    }
    receive
}

fn follow(send: &UnboundedSender<Plugged>) {
    let mut open: BTreeMap<PathBuf, Open> = BTreeMap::new();
    let mut keys = Keys::default();
    let changes = Changes::new();
    look(&mut open);
    while !send.is_closed() {
        let now = Instant::now();
        for one in open.values_mut() {
            one.rests = one.rests.filter(|until| *until > now);
        }
        let awake: Vec<PathBuf> = open.iter().filter(|(_, one)| one.rests.is_none()).map(|(path, _)| path.clone()).collect();
        let mut waits: Vec<libc::pollfd> = awake.iter().map(|path| wait(open[path].device.as_raw_fd())).chain(changes.iter().map(|changes| wait(changes.0))).collect();
        // Up to a millisecond late, never early.
        let next = open.values().filter_map(|one| one.rests).min().map_or(-1, |until| until.duration_since(now).as_millis() as i32 + 1);
        // SAFETY: as many as the list has, which outlives the call.
        let ready = unsafe { libc::poll(waits.as_mut_ptr(), waits.len() as libc::nfds_t, next) };
        if ready < 0 {
            // A signal; anything else would only fail again at once.
            std::thread::sleep(REST);
            continue;
        }
        for (path, wait) in awake.iter().zip(&waits).filter(|(_, wait)| wait.revents != 0) {
            let Some(one) = open.get_mut(path) else { continue };
            let done = read(&mut one.device, &mut keys);
            let gone = wait.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
            match done {
                Ok(done) if !gone => {
                    if done.contains(&Plugged::Moved) {
                        one.rests = Some(Instant::now() + REST);
                    }
                    if done.into_iter().any(|done| send.unbounded_send(done).is_err()) {
                        return;
                    }
                }
                // Unplugged.
                _ => drop(open.remove(path)),
            }
        }
        if waits.len() > awake.len() && waits[awake.len()].revents != 0 {
            // udev has them ready a moment after they are there.
            std::thread::sleep(REST);
            changes.iter().for_each(Changes::read);
            look(&mut open);
        }
    }
}

fn wait(fd: i32) -> libc::pollfd {
    libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

/// Opens those that are not open yet.
fn look(open: &mut BTreeMap<PathBuf, Open>) {
    let Ok(entries) = std::fs::read_dir(DEVICES) else { return };
    for path in entries.flatten().map(|entry| entry.path()) {
        let is_event = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("event"));
        if is_event
            && !open.contains_key(&path)
            && let Some(device) = opened(&path)
        {
            open.insert(path, Open { device, rests: None });
        }
    }
}

/// The device there, if it is a mouse, a trackpad or has one of the keys.
fn opened(path: &Path) -> Option<Device> {
    let device = Device::open(path).ok()?;
    let keys = |key: KeyCode| device.supported_keys().is_some_and(|keys| keys.contains(key));
    let moves = |axis: RelativeAxisCode| device.supported_relative_axes().is_some_and(|axes| axes.contains(axis));
    let mouse = moves(RelativeAxisCode::REL_X) && moves(RelativeAxisCode::REL_Y) && keys(KeyCode::BTN_LEFT);
    let trackpad = keys(KeyCode::BTN_TOOL_FINGER);
    // A pad with a trackpad is no mouse, nor is what Steam makes of one; and
    // what this types itself (keyboard.rs) is not for this.
    let name = device.name().unwrap_or_default();
    let not = ["Controller", "Steam", "Valve"].iter().any(|word| name.contains(word)) || name.starts_with("molcajete") && name.ends_with("keyboard");
    ((mouse || trackpad || KEYS.into_iter().any(keys)) && !not && device.set_nonblocking(true).is_ok()).then_some(device)
}

/// What has been done with it since it was last asked, that it moved said
/// once.
fn read(device: &mut Device, keys: &mut Keys) -> std::io::Result<Vec<Plugged>> {
    let mut done = Vec::new();
    loop {
        match device.fetch_events() {
            Ok(events) => {
                for event in events {
                    match event.destructure() {
                        EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X | RelativeAxisCode::REL_Y, _) | EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y, _)
                            if !done.contains(&Plugged::Moved) =>
                        {
                            done.push(Plugged::Moved)
                        }
                        EventSummary::Key(_, key, value) => done.extend(keys.press(key, value, Instant::now())),
                        _ => {}
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(done),
            Err(error) => return Err(error),
        }
    }
}

/// Word of devices plugged in: they are looked for again.
struct Changes(i32);

impl Changes {
    fn new() -> Option<Changes> {
        let folder = std::ffi::CString::new(DEVICES).ok()?;
        // SAFETY: plain calls; the descriptor is this struct's alone.
        unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            // Made, and again once this program may open it.
            (fd >= 0 && libc::inotify_add_watch(fd, folder.as_ptr(), libc::IN_CREATE | libc::IN_ATTRIB) >= 0).then_some(Changes(fd))
        }
    }

    /// Which ones does not matter.
    fn read(&self) {
        let mut buffer = [0u8; 4096];
        // SAFETY: into a buffer of that size.
        while unsafe { libc::read(self.0, buffer.as_mut_ptr().cast(), buffer.len()) } > 0 {}
    }
}

impl Drop for Changes {
    fn drop(&mut self) {
        // SAFETY: opened by `new`, and closed only here.
        unsafe { libc::close(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_key_is_home_only_on_its_own() {
        let mut keys = Keys::default();
        let now = Instant::now();
        let windows = KeyCode::KEY_LEFTMETA;
        assert_eq!([keys.press(windows, 1, now), keys.press(windows, 2, now), keys.press(windows, 0, now)], [None, None, Some(Plugged::Home)]);
        // A shortcut, and one held in thought.
        assert_eq!([keys.press(windows, 1, now), keys.press(KeyCode::KEY_Q, 1, now), keys.press(KeyCode::KEY_Q, 0, now), keys.press(windows, 0, now)], [None; 4]);
        assert_eq!([keys.press(windows, 1, now), keys.press(windows, 0, now + TAP)], [None; 2]);
        // Let go with nothing said of it going down.
        assert_eq!(keys.press(windows, 0, now), None);
    }

    #[test]
    fn the_volume_repeats_and_the_rest_does_not() {
        let mut keys = Keys::default();
        let now = Instant::now();
        let up = Some(Plugged::Volume { up: true });
        let after = |far: u64| now + Duration::from_millis(far);
        let held = [(1, 0), (2, 250), (2, 283), (2, 316), (2, 349), (0, 360), (1, 370)];
        assert_eq!(held.map(|(value, at)| keys.press(KeyCode::KEY_VOLUMEUP, value, after(at))), [up, up, None, None, up, None, up]);
        assert_eq!([1, 2, 0].map(|value| keys.press(KeyCode::KEY_MUTE, value, now)), [Some(Plugged::Mute), None, None]);
        assert_eq!(keys.press(KeyCode::KEY_A, 1, now), None);
    }

    /// `cargo test -- --ignored --nocapture which_are_plugged_in`: what this
    /// machine has.
    #[test]
    #[ignore = "looks at the devices plugged in"]
    fn which_are_plugged_in() {
        let mut open = BTreeMap::new();
        look(&mut open);
        for (path, one) in &mut open {
            let done = read(&mut one.device, &mut Keys::default());
            println!("{}: {:?}, {done:?}", path.display(), one.device.name());
        }
    }
}
