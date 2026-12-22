//! Whether a mouse is being moved: one plugged in, a keyboard's trackpad, a
//! phone's (phones/mouse.rs). The TV's session draws no pointer, since
//! hardly anything there has a use for one; this is how the home screen
//! knows to have it drawn (home/mouse.rs). The mouse the controller becomes
//! is not among them: its pointer is drawn by cursor.rs.
//!
//! Read straight from the kernel, as controllers are. A mouse says a
//! thousand times a second that it moved: it is asked four times at most.

use std::{
    collections::BTreeMap,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::Duration,
};

use evdev::{AbsoluteAxisCode, Device, EventSummary, KeyCode, RelativeAxisCode};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

const DEVICES: &str = "/dev/input";
/// How long a mouse that moved is not looked at again.
const REST: Duration = Duration::from_millis(250);

/// Something each time a mouse has moved.
pub fn watch() -> UnboundedReceiver<()> {
    let (send, receive) = unbounded();
    if let Err(error) = std::thread::Builder::new().name("mice".into()).spawn(move || follow(&send)) {
        eprintln!("molcajete: could not start the mice thread: {error}");
    }
    receive
}

fn follow(send: &UnboundedSender<()>) {
    let mut mice: BTreeMap<PathBuf, Device> = BTreeMap::new();
    let changes = Changes::new();
    look(&mut mice);
    while !send.is_closed() {
        let paths: Vec<PathBuf> = mice.keys().cloned().collect();
        let mut waits: Vec<libc::pollfd> = mice.values().map(|mouse| wait(mouse.as_raw_fd())).chain(changes.iter().map(|changes| wait(changes.0))).collect();
        // SAFETY: as many as the list has, which outlives the call.
        let ready = unsafe { libc::poll(waits.as_mut_ptr(), waits.len() as libc::nfds_t, -1) };
        if ready < 0 {
            // A signal; anything else would only fail again at once.
            std::thread::sleep(REST);
            continue;
        }
        let mut moved = false;
        for (path, wait) in paths.iter().zip(&waits).filter(|(_, wait)| wait.revents != 0) {
            match mice.get_mut(path).map(moves) {
                Some(Ok(moves)) => moved |= moves,
                // Unplugged, or a pad's own that input.rs has to itself.
                _ => drop(mice.remove(path)),
            }
            if wait.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                mice.remove(path);
            }
        }
        if waits.len() > paths.len() && waits[paths.len()].revents != 0 {
            changes.iter().for_each(Changes::read);
            look(&mut mice);
        }
        if moved && send.unbounded_send(()).is_err() {
            return;
        }
        std::thread::sleep(REST);
    }
}

fn wait(fd: i32) -> libc::pollfd {
    libc::pollfd { fd, events: libc::POLLIN, revents: 0 }
}

/// Opens the mice that are not open yet.
fn look(mice: &mut BTreeMap<PathBuf, Device>) {
    let Ok(entries) = std::fs::read_dir(DEVICES) else { return };
    for path in entries.flatten().map(|entry| entry.path()) {
        let is_event = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("event"));
        if is_event
            && !mice.contains_key(&path)
            && let Some(mouse) = open(&path)
        {
            mice.insert(path, mouse);
        }
    }
}

/// The device there, if it is a mouse or a trackpad.
fn open(path: &Path) -> Option<Device> {
    let device = Device::open(path).ok()?;
    let keys = |key: KeyCode| device.supported_keys().is_some_and(|keys| keys.contains(key));
    let moves = |axis: RelativeAxisCode| device.supported_relative_axes().is_some_and(|axes| axes.contains(axis));
    let mouse = moves(RelativeAxisCode::REL_X) && moves(RelativeAxisCode::REL_Y) && keys(KeyCode::BTN_LEFT);
    let trackpad = keys(KeyCode::BTN_TOOL_FINGER);
    // A pad with a trackpad is no mouse, nor is what Steam makes of one.
    let pads = device.name().is_some_and(|name| ["Controller", "Steam", "Valve"].iter().any(|word| name.contains(word)));
    ((mouse || trackpad) && !pads && device.set_nonblocking(true).is_ok()).then_some(device)
}

/// Whether what it has said since it was last asked is that it moved.
fn moves(mouse: &mut Device) -> std::io::Result<bool> {
    let mut moved = false;
    loop {
        match mouse.fetch_events() {
            Ok(events) => {
                for event in events {
                    moved |= matches!(
                        event.destructure(),
                        EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X | RelativeAxisCode::REL_Y, _)
                            | EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_X | AbsoluteAxisCode::ABS_Y, _)
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(moved),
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

    /// `cargo test -- --ignored --nocapture which_are_mice`: what this
    /// machine has.
    #[test]
    #[ignore = "looks at the devices plugged in"]
    fn which_are_mice() {
        let mut mice = BTreeMap::new();
        look(&mut mice);
        for (path, mouse) in &mut mice {
            let moved = moves(mouse);
            println!("{}: {:?}, moved: {moved:?}", path.display(), mouse.name());
        }
    }
}
