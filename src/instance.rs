//! One home screen per display. A second copy started on the same display
//! (by hand, by a test, or by a script that forgot it was not in a nested
//! compositor) would read and grab every controller too, and the one on
//! the TV would get no presses at all: it happened once for eight minutes.
//!
//! So before anything else (controllers, the on-screen keyboard's virtual
//! device, sound, the window), the home screen takes an exclusive `flock`
//! on a file beside its display's Wayland socket (in XDG_RUNTIME_DIR), found
//! as libwayland finds it and with links resolved, so every way of naming
//! the same compositor comes to the same lock. The kernel lets
//! go of it when the process ends however it ends (a crash, SIGKILL), so it
//! is never left stale. A copy that finds it held waits briefly, for the
//! copy before it to finish quitting (an update's restart), then says so
//! and exits without touching any input.
//!
//! A copy with no compositor to show on (no Wayland socket where
//! WAYLAND_DISPLAY says, or at `wayland-0` when it is unset, as over ssh)
//! could never show anything, yet would still take the controllers: it does
//! not start either. (This build of GPUI speaks only Wayland, so DISPLAY
//! counts for nothing.)
//!
//! The YouTube helper (`--youtube`) is not a home screen and takes no lock;
//! a nested compositor for testing has a display of its own, and its own
//! lock.

use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How long a new copy waits for the one before it to let go: an update's
/// restart starts the next copy only once the last has exited, so this is
/// only for a slow exit.
pub const WAIT: Duration = Duration::from_secs(2);

/// How often a held lock is tried again while waiting.
const RETRY: Duration = Duration::from_millis(100);

/// Why this copy is not to be the home screen.
#[derive(Debug)]
pub enum Refused {
    /// No compositor to show on: nothing at this socket path, if one could
    /// be worked out.
    NoDisplay(Option<PathBuf>),
    /// Another copy holds the lock for this display (its socket).
    Running(PathBuf),
    /// The lock file could not be opened or locked.
    Failed(PathBuf, io::Error),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoDisplay(Some(socket)) => write!(f, "no Wayland display at {}, so not starting", socket.display()),
            Refused::NoDisplay(None) => write!(f, "no Wayland display (WAYLAND_DISPLAY names no socket and XDG_RUNTIME_DIR is unset), so not starting"),
            Refused::Running(socket) => {
                write!(f, "another molcajete is already the home screen on {}, so not starting", socket.display())
            }
            Refused::Failed(path, error) => write!(f, "could not take {}: {error}", path.display()),
        }
    }
}

/// Where the compositor's socket is, as libwayland looks for it:
/// WAYLAND_DISPLAY (`wayland-0` when unset), in XDG_RUNTIME_DIR unless it
/// is a path already.
pub fn socket_path(wayland: Option<&str>, runtime: Option<&Path>) -> Option<PathBuf> {
    let name = wayland.filter(|name| !name.is_empty()).unwrap_or("wayland-0");
    if name.starts_with('/') {
        Some(PathBuf::from(name))
    } else {
        runtime.map(|dir| dir.join(name))
    }
}

/// The socket a compositor is really listening on at `socket`, links
/// resolved, so every name for it is the same; none if nothing is there.
pub fn real_socket(socket: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    let real = std::fs::canonicalize(socket).ok()?;
    std::fs::metadata(&real).ok()?.file_type().is_socket().then_some(real)
}

/// A file of ours beside this display's socket, called after it: other
/// displays' copies have their own.
pub fn beside_display(ending: &str) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    let display = socket_path(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), runtime.as_deref())?;
    let mut name = real_socket(&display)?.into_os_string();
    name.push(ending);
    Some(name.into())
}

/// The lock file for the compositor at `socket` (a real one): beside it.
pub fn lock_path(socket: &Path) -> PathBuf {
    let mut name = socket.as_os_str().to_owned();
    name.push(".molcajete.lock");
    PathBuf::from(name)
}

/// Takes the lock at `path` for the display at `socket`, trying again for
/// up to `wait` while another process holds it. The lock lasts as long as
/// the returned file is open; it is closed on exec, so the programs the
/// home screen starts (mpv, YouTube's helper, games) never hold it after
/// the home screen is gone.
pub fn lock(path: &Path, socket: &Path, wait: Duration) -> Result<File, Refused> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(|error| Refused::Failed(path.to_path_buf(), error))?;
    let until = Instant::now() + wait;
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EWOULDBLOCK) && error.kind() != io::ErrorKind::Interrupted {
            return Err(Refused::Failed(path.to_path_buf(), error));
        }
        if Instant::now() >= until {
            return Err(Refused::Running(socket.to_path_buf()));
        }
        std::thread::sleep(RETRY);
    }
}

/// The lock for this copy's display, from its environment, and its path
/// (health.rs keeps its note beside it).
pub fn take() -> Result<(File, PathBuf), Refused> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    let socket = socket_path(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), runtime.as_deref()).ok_or(Refused::NoDisplay(None))?;
    let real = real_socket(&socket).ok_or(Refused::NoDisplay(Some(socket)))?;
    let path = lock_path(&real);
    lock(&path, &real, WAIT).map(|file| (file, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("molcajete-instance-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A listening socket at `path`, as a compositor makes.
    fn listen(path: &Path) -> std::os::unix::net::UnixListener {
        std::os::unix::net::UnixListener::bind(path).unwrap()
    }

    #[test]
    fn every_name_for_a_display_comes_to_one_lock() {
        let dir = dir("names");
        let _compositor = listen(&dir.join("wayland-1"));
        assert_eq!(socket_path(Some("wayland-1"), Some(&dir)), Some(dir.join("wayland-1")));
        // Unset: libwayland's default.
        assert_eq!(socket_path(None, Some(&dir)), Some(dir.join("wayland-0")));
        assert_eq!(socket_path(Some(""), Some(&dir)), Some(dir.join("wayland-0")));
        // A path is taken as it is; a name needs the runtime directory.
        assert_eq!(socket_path(Some("/run/test/wayland-9"), None), Some(PathBuf::from("/run/test/wayland-9")));
        assert_eq!(socket_path(Some("wayland-1"), None), None);
        // The same socket by its name, its path, and a link to it.
        std::os::unix::fs::symlink(dir.join("wayland-1"), dir.join("tv")).unwrap();
        let by_name = real_socket(&socket_path(Some("wayland-1"), Some(&dir)).unwrap()).unwrap();
        let by_path = real_socket(&socket_path(Some(dir.join("wayland-1").to_str().unwrap()), None).unwrap()).unwrap();
        let by_link = real_socket(&dir.join("tv")).unwrap();
        assert_eq!(lock_path(&by_name), lock_path(&by_path));
        assert_eq!(lock_path(&by_name), lock_path(&by_link));
        assert!(lock_path(&by_name).to_str().unwrap().ends_with("/wayland-1.molcajete.lock"));
        // Over ssh: no WAYLAND_DISPLAY and nothing at wayland-0, or a name
        // with nothing behind it, or a file that is not a socket.
        assert_eq!(real_socket(&dir.join("wayland-0")), None);
        std::fs::write(dir.join("wayland-5"), "").unwrap();
        assert_eq!(real_socket(&dir.join("wayland-5")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_second_copy_on_the_same_display_is_refused() {
        let dir = dir("second");
        let tv = dir.join("wayland-1");
        let path = lock_path(&tv);
        let first = lock(&path, &tv, Duration::ZERO).expect("the first copy");
        let started = Instant::now();
        match lock(&path, &tv, Duration::from_millis(300)) {
            Err(Refused::Running(socket)) => assert_eq!(socket, tv),
            other => panic!("{other:?}"),
        }
        assert!(started.elapsed() >= Duration::from_millis(300), "it waited for the first to go");
        // Another display (a nested compositor) is its own.
        let nested_socket = dir.join("wayland-2");
        let nested = lock(&lock_path(&nested_socket), &nested_socket, Duration::ZERO).expect("a nested copy");
        drop((first, nested));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_next_copy_gets_it_once_the_last_has_quit() {
        // An update's restart: the new copy starts while the old is still
        // on its way out, and gets the lock when it goes.
        let dir = dir("restart");
        let tv = dir.join("wayland-1");
        let path = lock_path(&tv);
        let old = lock(&path, &tv, Duration::ZERO).unwrap();
        let quitting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(old);
        });
        let started = Instant::now();
        lock(&path, &tv, WAIT).expect("the new copy");
        assert!(started.elapsed() >= Duration::from_millis(300) && started.elapsed() < WAIT);
        quitting.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_process_that_dies_lets_go_and_children_never_hold_it() {
        let dir = dir("die");
        let tv = dir.join("wayland-1");
        let path = lock_path(&tv);
        // A copy that holds the lock and is then killed: a forked child
        // shares this lock, which stays held once this process lets go of
        // its own handle, until the child dies.
        let held = lock(&path, &tv, Duration::ZERO).unwrap();
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork");
        if child == 0 {
            // Only what is safe after fork: wait to be killed.
            loop {
                unsafe { libc::pause() };
            }
        }
        drop(held);
        assert!(matches!(lock(&path, &tv, Duration::ZERO), Err(Refused::Running(_))), "the child holds it");
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
        let lock_now = lock(&path, &tv, Duration::ZERO).expect("let go when killed");
        // What this copy starts while holding it (mpv, YouTube's helper)
        // does not keep it after: it is closed on exec.
        let mut started = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        drop(lock_now);
        // Between its fork and its exec the child still has the lock's file
        // open (close-on-exec only acts at the exec): a moment to get there.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while lock(&path, &tv, Duration::ZERO).is_err() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        lock(&path, &tv, Duration::ZERO).expect("not held by what it started");
        started.kill().unwrap();
        started.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
