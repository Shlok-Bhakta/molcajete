//! One home screen per display. A second copy started on the same display
//! (by hand, by a test, or by a script that forgot it was not in a nested
//! compositor) would read and grab every controller too, and the one on
//! the TV would get no presses at all: it happened once for eight minutes.
//!
//! So before anything else (controllers, the on-screen keyboard's virtual
//! device, sound, the window), the home screen takes an exclusive `flock`
//! on a file named for its display, under XDG_RUNTIME_DIR. The kernel lets
//! go of it when the process ends however it ends (a crash, SIGKILL), so it
//! is never left stale. A copy that finds it held waits briefly, for the
//! copy before it to finish quitting (an update's restart), then says so
//! and exits without touching any input.
//!
//! A copy with no display at all (WAYLAND_DISPLAY and DISPLAY both unset,
//! as over ssh) could never show anything, yet would still take the
//! controllers: it does not start either.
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
    /// No display to show on.
    NoDisplay,
    /// Another copy holds the lock for this display (`String`).
    Running(String),
    /// The lock file could not be opened or locked.
    Failed(PathBuf, io::Error),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::NoDisplay => write!(f, "no display (neither WAYLAND_DISPLAY nor DISPLAY is set), so not starting"),
            Refused::Running(display) => write!(f, "another molcajete is already the home screen on {display}, so not starting"),
            Refused::Failed(path, error) => write!(f, "could not take {}: {error}", path.display()),
        }
    }
}

/// The display this copy would show on, as a name for its lock: the
/// Wayland socket (`wayland-1`), else the X display (`x:0`). Slashes (an
/// absolute socket path) become underscores.
pub fn display_name(wayland: Option<&str>, x11: Option<&str>) -> Option<String> {
    let name = match (wayland.filter(|name| !name.is_empty()), x11.filter(|name| !name.is_empty())) {
        (Some(wayland), _) => wayland.to_string(),
        (None, Some(x11)) => format!("x{x11}"),
        (None, None) => return None,
    };
    Some(name.replace('/', "_"))
}

/// The lock file for `display`: in `runtime` (XDG_RUNTIME_DIR), else the
/// temporary directory under this user's id.
pub fn lock_path(runtime: Option<&Path>, display: &str) -> PathBuf {
    match runtime {
        Some(dir) => dir.join(format!("molcajete-{display}.lock")),
        None => std::env::temp_dir().join(format!("molcajete-{}-{display}.lock", unsafe { libc::getuid() })),
    }
}

/// Takes the lock at `path`, trying again for up to `wait` while another
/// process holds it. The lock lasts as long as the returned file is open;
/// it is closed on exec, so the programs the home screen starts (mpv,
/// YouTube's helper, games) never hold it after the home screen is gone.
pub fn lock(path: &Path, display: &str, wait: Duration) -> Result<File, Refused> {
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
            return Err(Refused::Running(display.to_string()));
        }
        std::thread::sleep(RETRY);
    }
}

/// The lock for this copy's display, from its environment.
pub fn take() -> Result<File, Refused> {
    let display = display_name(std::env::var("WAYLAND_DISPLAY").ok().as_deref(), std::env::var("DISPLAY").ok().as_deref())
        .ok_or(Refused::NoDisplay)?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from);
    lock(&lock_path(runtime.as_deref(), &display), &display, WAIT)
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

    #[test]
    fn each_display_has_its_own_name() {
        assert_eq!(display_name(Some("wayland-1"), None).as_deref(), Some("wayland-1"));
        assert_eq!(display_name(Some("wayland-1"), Some(":0")).as_deref(), Some("wayland-1"));
        assert_eq!(display_name(None, Some(":0")).as_deref(), Some("x:0"));
        assert_eq!(display_name(Some(""), Some(":1")).as_deref(), Some("x:1"));
        assert_eq!(display_name(Some("/run/test/wayland-9"), None).as_deref(), Some("_run_test_wayland-9"));
        // Over ssh: nothing to show on, so no home screen.
        assert_eq!(display_name(None, None), None);
        assert_eq!(display_name(Some(""), Some("")), None);
        let runtime = PathBuf::from("/run/user/1000");
        assert_eq!(lock_path(Some(&runtime), "wayland-1"), PathBuf::from("/run/user/1000/molcajete-wayland-1.lock"));
        assert!(lock_path(None, "wayland-1").starts_with(std::env::temp_dir()));
    }

    #[test]
    fn a_second_copy_on_the_same_display_is_refused() {
        let dir = dir("second");
        let path = lock_path(Some(&dir), "wayland-1");
        let first = lock(&path, "wayland-1", Duration::ZERO).expect("the first copy");
        let started = Instant::now();
        match lock(&path, "wayland-1", Duration::from_millis(300)) {
            Err(Refused::Running(display)) => assert_eq!(display, "wayland-1"),
            other => panic!("{other:?}"),
        }
        assert!(started.elapsed() >= Duration::from_millis(300), "it waited for the first to go");
        // Another display (a nested compositor) is its own.
        let nested = lock(&lock_path(Some(&dir), "wayland-2"), "wayland-2", Duration::ZERO).expect("a nested copy");
        drop((first, nested));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_next_copy_gets_it_once_the_last_has_quit() {
        // An update's restart: the new copy starts while the old is still
        // on its way out, and gets the lock when it goes.
        let dir = dir("restart");
        let path = lock_path(Some(&dir), "wayland-1");
        let old = lock(&path, "wayland-1", Duration::ZERO).unwrap();
        let quitting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(old);
        });
        let started = Instant::now();
        lock(&path, "wayland-1", WAIT).expect("the new copy");
        assert!(started.elapsed() >= Duration::from_millis(300) && started.elapsed() < WAIT);
        quitting.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_process_that_dies_lets_go_and_children_never_hold_it() {
        let dir = dir("die");
        let path = lock_path(Some(&dir), "wayland-1");
        // A copy that holds the lock and is then killed: a forked child
        // shares this lock, which stays held once this process lets go of
        // its own handle, until the child dies.
        let held = lock(&path, "wayland-1", Duration::ZERO).unwrap();
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork");
        if child == 0 {
            // Only what is safe after fork: wait to be killed.
            loop {
                unsafe { libc::pause() };
            }
        }
        drop(held);
        assert!(matches!(lock(&path, "wayland-1", Duration::ZERO), Err(Refused::Running(_))), "the child holds it");
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
        let lock_now = lock(&path, "wayland-1", Duration::ZERO).expect("let go when killed");
        // What this copy starts while holding it (mpv, YouTube's helper)
        // does not keep it after: it is closed on exec.
        let mut started = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        drop(lock_now);
        lock(&path, "wayland-1", Duration::ZERO).expect("not held by what it started");
        started.kill().unwrap();
        started.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
