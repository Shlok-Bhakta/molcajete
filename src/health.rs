//! A start that dies soon after starting must not die the same way at the
//! next start. The TV's console starts the home screen again when it exits,
//! and after three exits within `QUICK` of starting gives up on the version
//! (and, for the oldest, on the home screen). One damaged or unexpected
//! kept file read at every start (as a kept-shelves file with an empty
//! shelf once was) would do that by itself.
//!
//! So each start leaves a note beside its display's lock, in XDG_RUNTIME_DIR:
//! `starting` until it has run `QUICK` and drawn its first frame (one slow
//! to open its window has not read its kept shelves yet), after which the
//! note goes. A quit on
//! purpose (an update's restart, Settings' restart) or a SIGTERM (a `kill`)
//! in that time writes `stopped`. A panic on the main thread or a SIGABRT
//! writes a crash marker beside it, which no other write touches.
//!
//! The next start, finding a crash marker or a note still saying
//! `starting` (it died some other way: a segfault in a driver, say, at any
//! point in those seconds), sets aside the one thing a start reads that it
//! did not make itself and no person typed: the cache folder, with the kept
//! shelves in it, and reads none of it that start even if it could not be
//! moved (a read-only one). Moved beside as `.set-aside`, never deleted (the copy set
//! aside the time before is deleted, after the start, off its way). Nothing
//! else read at start can crash it: the settings and the Jellyfin sign-in
//! are read as defaults or "signed out" whatever is in them, and the track
//! choices, the storage scan and the browser hint are only read later.
//!
//! So bad kept state costs one quick exit, never the three that make the
//! console give up. `stopped` or no note counts for nothing; a power cut
//! empties the runtime folder; a note older than `STALE` (left by a version
//! without this, say) is ignored. A test copy only says what it would set
//! aside, unless `MOLCAJETE_TEST_HEALTH` is set (its HOME may be the real
//! one).
//!
//! A panic on the main thread ends the process at once (exit 101) rather
//! than unwinding through GPUI's window teardown, which in the NVIDIA
//! driver was seen to hang for seconds or die of SIGSEGV; an alarm ends it
//! in three seconds if even printing the panic blocks.

use std::{
    ffi::CString,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How soon after starting an exit counts as quick: the console's own
/// count (nixos-config, `console-app`).
pub const QUICK: Duration = Duration::from_secs(10);

/// A note or marker older than this is not about the last start.
const STALE: Duration = Duration::from_secs(600);

/// How the last start went, by its note and crash marker.
#[derive(Debug, PartialEq)]
enum Last {
    /// It ran its time, stopped on purpose, or there is nothing (fresh).
    Fine,
    /// It died within `QUICK`: a crash marker, or a note still saying
    /// `starting`.
    Died,
}

fn read(note: Option<&str>, crashed: bool) -> Last {
    let state = note.and_then(|note| note.lines().find_map(|line| line.strip_prefix("state="))).map(str::trim);
    if crashed || state == Some("starting") { Last::Died } else { Last::Fine }
}

/// The text of `path`, if it is there and was written within `STALE`.
fn fresh(path: &Path) -> Option<String> {
    let age = std::fs::metadata(path).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    (age < STALE).then(|| std::fs::read_to_string(path).unwrap_or_default())
}

/// What a start that follows one that died sets aside.
pub fn kept_cache() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache/molcajete"))
}

/// Moves the folder `path` beside itself as `<name>.set-aside`. The copy
/// set aside before is first moved out of the way, to be deleted later
/// (returned): deleting hundreds of pictures is not for before the first
/// frame. A folder that cannot be moved (a mount, say) has what is in it
/// moved into a `.set-aside` folder inside it instead, so it is not read
/// either way.
fn set_aside(path: &Path) -> Option<PathBuf> {
    std::fs::symlink_metadata(path).ok()?;
    let beside = |ending: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(ending);
        PathBuf::from(name)
    };
    let aside = beside(".set-aside");
    let older = beside(&format!(".set-aside.old-{}", std::process::id()));
    let older = std::fs::rename(&aside, &older).ok().map(|()| older);
    let moved = std::fs::rename(path, &aside).or_else(|error| {
        if !path.is_dir() {
            return Err(error);
        }
        let inside = path.join(".set-aside");
        let _ = std::fs::remove_dir_all(&inside);
        std::fs::create_dir(&inside)?;
        // Every entry, whatever one of them does: what cannot be moved (a
        // mount itself) is a cache, and deleted, or left if even that fails.
        for entry in std::fs::read_dir(path)?.flatten() {
            if entry.file_name() == ".set-aside" {
                continue;
            }
            if std::fs::rename(entry.path(), inside.join(entry.file_name())).is_err() {
                let _ = std::fs::remove_dir_all(entry.path()).or_else(|_| std::fs::remove_file(entry.path()));
            }
        }
        Ok(())
    });
    match moved {
        Ok(()) => eprintln!("molcajete: set aside {} (the last start died soon after starting)", path.display()),
        Err(error) => eprintln!("molcajete: could not set aside {}: {error}", path.display()),
    }
    older
}

/// The note and the crash marker.
struct Note {
    path: PathBuf,
    crashed_path: PathBuf,
    /// Ready-made for the signal handlers, which may only call what is safe
    /// in one.
    c_path: CString,
    c_crashed_path: CString,
}

static NOTE: OnceLock<Note> = OnceLock::new();
/// The last start died soon after starting: this one reads nothing kept,
/// whether or not the cache could be moved out of the way (a read-only
/// one cannot).
static DISTRUST: AtomicBool = AtomicBool::new(false);

/// Whether what the home screen kept may be read this start (the kept
/// shelves: jellyfin/library.rs).
pub fn trust_kept() -> bool {
    !DISTRUST.load(Ordering::SeqCst)
}
/// Set once the start has run `QUICK` and drawn its first frame: an exit
/// after is not a quick one.
static PAST: AtomicBool = AtomicBool::new(false);
/// Set as a panic on the main thread begins: a SIGTERM then is no stop on
/// purpose, and writes nothing over the crash on its way.
static PANICKING: AtomicBool = AtomicBool::new(false);
/// When the first frame began (`first_frame`).
static DREW: OnceLock<std::time::Instant> = OnceLock::new();
/// How long after its first frame began a start counts as having drawn it:
/// a crash in drawing it (in a driver, say) is still a crash at start.
const DRAWN_AFTER: Duration = Duration::from_secs(2);

/// Writes `text` to `path` and syncs it, so it is there for the next start
/// whatever ends this one (XDG_RUNTIME_DIR is normally memory, where the
/// sync costs nothing; on a disk it would matter).
fn write_synced(path: &Path, text: &[u8]) {
    use std::io::Write;
    let _ = std::fs::File::create(path).and_then(|mut file| {
        file.write_all(text)?;
        file.sync_all()
    });
}

/// `text` written to `path` with only calls safe in a signal handler.
fn write_in_handler(path: &CString, text: &[u8]) {
    unsafe {
        let fd = libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, 0o644);
        if fd >= 0 {
            libc::write(fd, text.as_ptr().cast(), text.len());
            libc::fsync(fd);
            libc::close(fd);
        }
    }
}

/// Called first thing, with the lock's path (instance.rs) to keep the note
/// beside: reads how the last start went, sets aside the kept cache if it
/// died, and starts this start's note. Whether anything was set aside.
pub fn start(lock: &Path) -> bool {
    let beside = |ending: &str| {
        let mut path = lock.as_os_str().to_owned();
        path.push(ending);
        PathBuf::from(path)
    };
    let (path, crashed_path) = (beside(".health"), beside(".crashed"));
    let died = read(fresh(&path).as_deref(), fresh(&crashed_path).is_some()) == Last::Died;
    // A test copy (its HOME may be the real one) only says what it would
    // do, and leaves the note and marker alone, for the real start next.
    let test_copy = crate::dry_launch() && std::env::var_os("MOLCAJETE_TEST_HEALTH").is_none_or(|value| value.is_empty());
    if test_copy {
        if let Some(cache) = kept_cache().filter(|_| died) {
            eprintln!("molcajete: test copy: would set aside {} (the last start died soon after starting)", cache.display());
        }
        // Its panics still end it at once, as the real one's do.
        end_panics_at_once();
        return died;
    }
    DISTRUST.store(died, Ordering::SeqCst);
    let _ = std::fs::remove_file(&crashed_path);
    let older = kept_cache().filter(|_| died).and_then(|cache| set_aside(&cache));
    let (Ok(c_path), Ok(c_crashed_path)) =
        (CString::new(path.as_os_str().as_encoded_bytes()), CString::new(crashed_path.as_os_str().as_encoded_bytes()))
    else {
        return died;
    };
    if NOTE.set(Note { path, crashed_path, c_path, c_crashed_path }).is_err() {
        return died;
    }
    if let Some(note) = NOTE.get() {
        write_synced(&note.path, b"state=starting\n");
    }
    end_panics_at_once();
    unsafe {
        libc::signal(libc::SIGABRT, on_abort as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
    }
    // The copy set aside the time before, now that the start is under way,
    // on a thread of its own: hundreds of pictures take a while.
    if let Some(older) = older {
        std::thread::Builder::new().name("set aside".into()).spawn(move || std::fs::remove_dir_all(older)).ok();
    }
    // Past its time once it has run `QUICK` and drawn its first frame:
    // a start slow to open its window has not read its kept shelves yet.
    let started = std::time::Instant::now();
    std::thread::Builder::new()
        .name("health".into())
        .spawn(move || {
            while started.elapsed() < QUICK || DREW.get().is_none_or(|at| at.elapsed() < DRAWN_AFTER) {
                std::thread::sleep(Duration::from_millis(250));
            }
            // The note goes first: a SIGTERM in between still writes
            // `stopped` (no note at all would do as well), never leaves
            // `starting` for a start that did nothing wrong.
            if let Some(note) = NOTE.get() {
                let _ = std::fs::remove_file(&note.path);
                let _ = std::fs::remove_file(&note.crashed_path);
            }
            PAST.store(true, Ordering::SeqCst);
        })
        .ok();
    died
}

/// The first frame is being drawn (`start` waits for it as well as its
/// time).
pub fn first_frame() {
    let _ = DREW.set(std::time::Instant::now());
}

/// A panic on the main thread marks the crash (when a note is kept) and
/// ends the process at once.
fn end_panics_at_once() {
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Only the main thread's panics end the home screen; a background
        // thread's is its own.
        let main = std::thread::current().name() == Some("main");
        if main {
            PANICKING.store(true, Ordering::SeqCst);
            // Whatever below might block (stderr into a full pipe, say),
            // the process is gone in three seconds: SIGALRM ends it.
            unsafe { libc::alarm(3) };
            if !PAST.load(Ordering::SeqCst)
                && let Some(note) = NOTE.get()
            {
                write_synced(&note.crashed_path, b"crashed\n");
                // Past its time while writing: not a quick exit after all.
                if PAST.load(Ordering::SeqCst) {
                    let _ = std::fs::remove_file(&note.crashed_path);
                }
            }
        }
        earlier(info);
        // And end it now. Unwound, the panic leaves GPUI's run loop and
        // drops the window, whose surface the NVIDIA driver tears down over
        // a Wayland connection already half gone: seen to hang for seconds
        // (a frozen TV the console never restarts, as the process is still
        // there) or die of SIGSEGV. Nothing in the unwinding is needed.
        // The panic was printed to stderr, which keeps nothing back;
        // stdout may (a pipe is block-buffered), so it is flushed first.
        // mpv dies with this process (PR_SET_PDEATHSIG; not for a
        // Bluetooth scan, which is started from a thread that ends at once,
        // so it is stopped here), and grabbed controllers and the virtual
        // keyboard go with its open files.
        if main {
            leave(101);
        }
    }));
}

/// Ends the process here and now, with nothing dropped or torn down.
pub fn leave(code: i32) -> ! {
    use std::io::Write;
    crate::settings::bluetooth::stop_scan_now();
    let _ = std::io::stdout().flush();
    unsafe { libc::_exit(code) }
}

/// Quitting on purpose (an update's restart, Settings' restart): not a
/// death, however soon.
pub fn stopped() {
    if !PAST.load(Ordering::SeqCst)
        && let Some(note) = NOTE.get()
    {
        write_synced(&note.path, b"state=stopped\n");
    }
}

/// SIGABRT: marks the crash, then dies of the signal as it would have.
extern "C" fn on_abort(signal: libc::c_int) {
    if !PAST.load(Ordering::SeqCst)
        && let Some(note) = NOTE.get()
    {
        write_in_handler(&note.c_crashed_path, b"crashed\n");
    }
    die_of(signal);
}

/// SIGTERM (a `kill`, or the session ending): stopped on purpose, then
/// ended by the signal as it would have been.
extern "C" fn on_term(signal: libc::c_int) {
    if !PAST.load(Ordering::SeqCst)
        && !PANICKING.load(Ordering::SeqCst)
        && let Some(note) = NOTE.get()
    {
        write_in_handler(&note.c_path, b"state=stopped\n");
    }
    die_of(signal);
}

fn die_of(signal: libc::c_int) {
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
        assert_eq!(read(None, false), Last::Fine, "no note: it ran its time, or the machine just started");
        assert_eq!(read(Some("state=stopped\n"), false), Last::Fine, "an update's restart, a kill");
        assert_eq!(read(Some("state=starting\n"), false), Last::Died, "died some unmarked way within its time");
        assert_eq!(read(None, true), Last::Died);
        // A crash marker wins over whatever the note says.
        assert_eq!(read(Some("state=stopped\n"), true), Last::Died);
        for odd in ["garbage", "state=\n", "\u{0}\u{1}"] {
            assert_eq!(read(Some(odd), false), Last::Fine, "{odd:?}");
        }
    }

    #[test]
    fn only_a_fresh_note_is_read() {
        let dir = std::env::temp_dir().join(format!("molcajete-fresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let note = dir.join("note");
        std::fs::write(&note, "state=starting\n").unwrap();
        assert_eq!(fresh(&note).as_deref(), Some("state=starting\n"));
        let old = std::time::SystemTime::now() - STALE - Duration::from_secs(1);
        std::fs::File::options().write(true).open(&note).unwrap().set_modified(old).unwrap();
        assert_eq!(fresh(&note), None, "left long ago, by a version without this");
        assert_eq!(fresh(&dir.join("absent")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_cache_is_set_aside_never_what_a_person_gave() {
        let cache = kept_cache().unwrap();
        assert!(cache.ends_with(".cache/molcajete"));
        // The window is the console's.
        assert_eq!(QUICK, Duration::from_secs(10));
    }

    #[test]
    fn setting_aside_moves_beside_and_empties_what_cannot_move() {
        let dir = std::env::temp_dir().join(format!("molcajete-aside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cache/pictures")).unwrap();
        std::fs::write(dir.join("cache/kept.json"), "[]").unwrap();
        std::fs::create_dir_all(dir.join("cache.set-aside/old")).unwrap();
        let older = set_aside(&dir.join("cache")).expect("the older copy, to delete later");
        assert!(!dir.join("cache").exists());
        assert!(dir.join("cache.set-aside/kept.json").exists());
        assert!(older.join("old").exists(), "kept until the start is under way");
        // Nothing there: nothing to do.
        assert_eq!(set_aside(&dir.join("absent")), None);
        assert!(!dir.join("absent.set-aside").exists());
        // A folder that cannot be moved (here its parent is read-only; on
        // the TV it could be a mount): what is in it is moved inside.
        use std::os::unix::fs::PermissionsExt;
        let stuck = dir.join("locked/cache");
        std::fs::create_dir_all(stuck.join("jellyfin")).unwrap();
        std::fs::write(stuck.join("shelves-lists-u1.json"), "[]").unwrap();
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
        set_aside(&stuck);
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let left: Vec<_> = std::fs::read_dir(&stuck).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, [".set-aside"]);
        assert!(stuck.join(".set-aside/shelves-lists-u1.json").exists() && stuck.join(".set-aside/jellyfin").is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
