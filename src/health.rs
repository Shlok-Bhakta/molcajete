//! A start that dies soon after starting must not die the same way at the
//! next start. The TV's console starts the home screen again when it exits,
//! and after three quick exits in a row gives up on the version (and, for
//! the oldest, on the home screen). One damaged or unexpected cache file
//! (as a kept-shelves file with an empty shelf once was) would do that at
//! every start.
//!
//! So each start leaves a note beside its display's lock, in XDG_RUNTIME_DIR:
//! `starting` at once, `running` at the first frame, and the note goes once
//! it has run `HEALTHY_AFTER`. A panic on the main thread in that time, or a
//! SIGABRT (an abort in a library, or Rust's own after a stack overflow),
//! writes `crashed`. (SIGSEGV is left to Rust, which reports stack
//! overflows by it; a start that dies of one before its first frame still
//! left `starting`.) The next start reads the note:
//!
//! - `crashed`, or `starting` (it never reached a first frame): the last
//!   start died soon after starting. This start sets aside what it would
//!   read that is only kept, never typed in: the cache folder (pictures,
//!   kept shelves, icons), the storage scan and the browser hint. If that
//!   start dies soon too, the next sets aside the settings and the track
//!   choices as well. Never the Jellyfin sign-in or the media servers'
//!   keys, which only a person can give again (and which a damaged file
//!   cannot crash on: they are read as "signed out" or "none").
//! - `running` (killed or restarted after its first frame, an update's
//!   restart among them) or no note: nothing is set aside.
//!
//! The runtime folder is emptied when the machine starts, so a power cut
//! never counts. Set aside means moved beside, never deleted.
//!
//! A panic on the main thread ends the process at once (exit 101) rather
//! than unwinding through GPUI's window teardown, which in the NVIDIA
//! driver was seen to hang for seconds or die of SIGSEGV.
//!
//! So bad kept state costs at most two quick exits, never the three that
//! make the console give up.

use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How long a start must run to count as healthy.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(20);

/// The most that is set aside: 1, the caches; 2, the settings too.
const MOST: u8 = 2;

/// What the last start's note says about it.
#[derive(Debug, PartialEq)]
enum Last {
    /// It ran its time, was stopped after its first frame, or there is no note.
    Fine,
    /// It died soon after starting, having set aside this much.
    Died(u8),
}

fn read(text: &str) -> Last {
    let field = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    let level = field("level").and_then(|level| level.trim().parse::<u8>().ok()).unwrap_or(0).min(MOST);
    match field("state").map(str::trim) {
        Some("starting" | "crashed") => Last::Died(level),
        _ => Last::Fine,
    }
}

/// How much this start sets aside, after a last start that went `last`.
fn level_after(last: &Last) -> u8 {
    match last {
        Last::Fine => 0,
        Last::Died(level) => (level + 1).min(MOST),
    }
}

/// What is set aside at `level`: kept files at 1, the settings too at 2.
pub fn set_aside_at(level: u8) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if level >= 1 {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        paths.extend(home.map(|home| home.join(".cache/molcajete")));
        paths.extend(crate::settings::storage::cache_file());
        paths.extend(crate::cursor::hint_file());
    }
    if level >= 2 {
        paths.extend(crate::settings::prefs::path());
        paths.extend(crate::choices::file());
    }
    paths
}

/// Moves `path` beside itself as `<name>.set-aside`, over any set aside
/// before.
fn set_aside(path: &Path) {
    if std::fs::symlink_metadata(path).is_err() {
        return;
    }
    let mut aside = path.as_os_str().to_owned();
    aside.push(".set-aside");
    let aside = PathBuf::from(aside);
    let _ = std::fs::remove_dir_all(&aside).or_else(|_| std::fs::remove_file(&aside));
    match std::fs::rename(path, &aside) {
        Ok(()) => eprintln!("molcajete: set aside {} (the last start died soon after starting)", path.display()),
        Err(error) => eprintln!("molcajete: could not set aside {}: {error}", path.display()),
    }
}

/// The note, and what to write in it if this start crashes.
struct Note {
    path: PathBuf,
    level: u8,
    /// For the signal handler, made before it is installed: it may only
    /// call what is safe in a signal handler.
    c_path: CString,
    crashed: Vec<u8>,
}

static NOTE: OnceLock<Note> = OnceLock::new();
/// Set once the start has run `HEALTHY_AFTER`: a crash after is no crash
/// at start.
static HEALTHY: AtomicBool = AtomicBool::new(false);

fn note_text(state: &str, level: u8) -> String {
    format!("state={state}\nlevel={level}\n")
}

/// Writes the note and syncs it, so it is there for the next start
/// whatever ends this one (XDG_RUNTIME_DIR is normally memory, where the
/// sync costs nothing; on a disk it would matter).
fn write_note(state: &str) {
    use std::io::Write;
    if let Some(note) = NOTE.get() {
        let _ = std::fs::File::create(&note.path).and_then(|mut file| {
            file.write_all(note_text(state, note.level).as_bytes())?;
            file.sync_all()
        });
    }
}

/// Called first thing, with the lock's path (instance.rs) to put the note
/// beside: reads the last start's note, sets aside what it calls for, and
/// starts this start's. Returns how much was set aside.
pub fn start(lock: &Path) -> u8 {
    let mut path = lock.as_os_str().to_owned();
    path.push(".health");
    let path = PathBuf::from(path);
    let level = level_after(&read(&std::fs::read_to_string(&path).unwrap_or_default()));
    for aside in set_aside_at(level) {
        set_aside(&aside);
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_encoded_bytes()) else { return level };
    let crashed = note_text("crashed", level).into_bytes();
    if NOTE.set(Note { path, level, c_path, crashed }).is_err() {
        return level;
    }
    write_note("starting");
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Only the main thread's panics end the home screen; a background
        // thread's is its own.
        let main = std::thread::current().name() == Some("main");
        if main && !HEALTHY.load(Ordering::Relaxed) {
            write_note("crashed");
        }
        earlier(info);
        // And end it now. Unwound, the panic leaves GPUI's run loop and
        // drops the window, whose surface the NVIDIA driver tears down over
        // a Wayland connection already half gone: seen to hang for seconds
        // (a frozen TV the console never restarts, as the process is still
        // there) or die of SIGSEGV. Nothing in the unwinding is needed.
        // The panic was printed to stderr, which keeps nothing back;
        // stdout may (a pipe is block-buffered), so it is flushed first.
        // mpv dies with this process (PR_SET_PDEATHSIG), and grabbed
        // controllers and the virtual keyboard go with its open files.
        if main {
            use std::io::Write;
            let _ = std::io::stdout().flush();
            unsafe { libc::_exit(101) };
        }
    }));
    unsafe { libc::signal(libc::SIGABRT, on_abort as *const () as libc::sighandler_t) };
    // Healthy after its time, whatever the interface thread is doing.
    std::thread::Builder::new()
        .name("health".into())
        .spawn(|| {
            std::thread::sleep(HEALTHY_AFTER);
            HEALTHY.store(true, Ordering::Relaxed);
            if let Some(note) = NOTE.get() {
                let _ = std::fs::remove_file(&note.path);
            }
        })
        .ok();
    level
}

/// The first frame is up: a stop from now on is no crash at start.
pub fn first_frame() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if !HEALTHY.load(Ordering::Relaxed) {
            write_note("running");
        }
    });
}

/// SIGABRT: notes the crash (only calls that are safe in a signal handler),
/// then dies of the signal as it would have.
extern "C" fn on_abort(signal: libc::c_int) {
    if !HEALTHY.load(Ordering::Relaxed)
        && let Some(note) = NOTE.get()
    {
        unsafe {
            let fd = libc::open(note.c_path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644);
            if fd >= 0 {
                libc::write(fd, note.crashed.as_ptr().cast(), note.crashed.len());
                libc::close(fd);
            }
        }
    }
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_start_that_died_soon_counts() {
        assert_eq!(read(""), Last::Fine, "no note: the last one ran its time");
        assert_eq!(read("state=running\nlevel=0\n"), Last::Fine, "stopped after its first frame: a kill or an update");
        assert_eq!(read("state=starting\nlevel=0\n"), Last::Died(0), "never reached a first frame");
        assert_eq!(read("state=crashed\nlevel=1\n"), Last::Died(1));
        // A note that says nothing sure is no reason to set anything aside.
        for odd in ["garbage", "state=\n", "\u{0}\u{1}", "state=crashed\nlevel=nine\n"] {
            assert!(matches!(read(odd), Last::Fine | Last::Died(0)), "{odd:?}");
        }
        assert_eq!(read("state=crashed\nlevel=200\n"), Last::Died(MOST));
    }

    #[test]
    fn each_quick_death_sets_aside_more_up_to_the_settings_never_the_sign_in() {
        assert_eq!(level_after(&Last::Fine), 0);
        assert_eq!(level_after(&Last::Died(0)), 1);
        assert_eq!(level_after(&Last::Died(1)), 2);
        assert_eq!(level_after(&Last::Died(2)), 2);
        assert!(set_aside_at(0).is_empty());
        let caches = set_aside_at(1);
        let settings = set_aside_at(2);
        assert!(caches.iter().any(|path| path.ends_with(".cache/molcajete")));
        assert!(caches.iter().all(|path| settings.contains(path)));
        assert!(settings.len() > caches.len());
        for path in &settings {
            let text = path.to_string_lossy();
            assert!(!text.contains("jellyfin.json") && !text.contains("media-servers"), "{text}");
        }
    }

    #[test]
    fn setting_aside_moves_beside_and_replaces_the_last() {
        let dir = std::env::temp_dir().join(format!("molcajete-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache/pictures")).unwrap();
        std::fs::write(dir.join("cache/kept.json"), "[]").unwrap();
        std::fs::create_dir_all(dir.join("cache.set-aside")).unwrap();
        set_aside(&dir.join("cache"));
        assert!(!dir.join("cache").exists());
        assert!(dir.join("cache.set-aside/kept.json").exists(), "the older one replaced");
        std::fs::write(dir.join("hint"), "").unwrap();
        set_aside(&dir.join("hint"));
        assert!(dir.join("hint.set-aside").exists());
        // Nothing there: nothing to do.
        set_aside(&dir.join("absent"));
        assert!(!dir.join("absent.set-aside").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
