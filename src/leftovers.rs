//! What a game's last run left behind. Quit from its own menu, a game can
//! leave a process running (Slay the Spire 2's crash reporter stayed a
//! day). Steam's `reaper` for that run waits for every process under it, so
//! Steam takes the game for still running: started again, it says
//! `WaitingPrevProcess` and starts nothing.
//!
//! Starting game X from the home screen looks for runs of X first (`find`):
//! only Steam's reaper for X in this display session, this user's, and what
//! is surely under it. If there are some, the home screen asks before it
//! ends them (`end`). Both block: not for the home screen's thread.

use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    time::Duration,
};

/// How long the processes have to end after SIGTERM before SIGKILL, and
/// after SIGKILL before the game is started anyway.
const GRACE: Duration = Duration::from_secs(4);
/// The first of those for Java: that is Minecraft, which saves its world on
/// the way out, and one cut off in the middle of it can lose it.
const SAVING: Duration = Duration::from_secs(30);

/// The processes of a game's runs, each held by a pidfd taken as it was
/// found, so a number used again by something else since is never
/// signalled.
#[derive(Default)]
pub struct Found {
    processes: Vec<Held>,
}

impl Found {
    pub fn is_empty(&self) -> bool {
        self.processes.is_empty()
    }
}

struct Held {
    pid: i32,
    fd: OwnedFd,
}

/// The runs of Steam game `id` (a number) going in this display session.
pub fn find(id: &str) -> Found {
    // Steam's own reaper, from its install (`~/.steam/root` is a link to it).
    let Some(steam) = crate::steam::root().and_then(|root| root.canonicalize().ok()) else { return Found::default() };
    let ours = Session::ours();
    let parents = parents();
    // Only a likely reaper is looked at closely.
    let named = |pid: i32| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| reaper_app(&cmdline).as_deref() == Some(id));
    let processes = parents.iter().filter(|&&(pid, _)| named(pid)).flat_map(|&(pid, _)| run_at(pid, id, &ours, &steam, &parents)).collect();
    Found { processes }
}

/// Ends what `found` holds: SIGTERM, SIGKILL to what is still there `GRACE`
/// (or `SAVING`) later, each through its pidfd. Then a moment for Steam to see it gone.
pub fn end(found: Found) {
    let fds: Vec<&OwnedFd> = found.processes.iter().map(|held| &held.fd).collect();
    let java = |held: &Held| std::fs::read_to_string(format!("/proc/{}/comm", held.pid)).is_ok_and(|name| name.trim() == "java");
    let grace = if found.processes.iter().any(java) { SAVING } else { GRACE };
    for fd in &fds {
        signal(fd, libc::SIGTERM);
    }
    if !wait_all(&fds, grace) {
        for fd in fds.iter().filter(|fd| !exited(fd)) {
            signal(fd, libc::SIGKILL);
        }
        wait_all(&fds, GRACE);
    }
    std::thread::sleep(Duration::from_secs(1));
}

/// Waits up to `limit` for every process to end. Whether they all did.
fn wait_all(fds: &[&OwnedFd], limit: Duration) -> bool {
    let until = std::time::Instant::now() + limit;
    loop {
        if fds.iter().all(|fd| exited(fd)) {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The run whose reaper is `reaper`, if it is Steam's reaper (a program
/// in `steam`, its install) for game `id` in this session: the reaper and every process under it whose whole chain
/// up to it is verified (`verified_child`). One that is not, and all under
/// it, is left out. `parents` is each process with its parent, from one
/// look through `/proc`.
fn run_at(reaper: i32, id: &str, ours: &Session, steam: &Path, parents: &[(i32, i32)]) -> Vec<Held> {
    match verified_reaper(reaper, id, ours, steam) {
        Some(root) => walk(root, |held| held.pid, parents, verified_child),
        None => Vec::new(),
    }
}

/// `root` and, level by level, each child (by `parents`) that `verify`
/// accepts given its verified parent. A child it refuses is not looked
/// under: what hangs under a process that cannot be vouched for is left.
fn walk<T>(root: T, pid: impl Fn(&T) -> i32, parents: &[(i32, i32)], mut verify: impl FnMut(i32, &T) -> Option<T>) -> Vec<T> {
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = pid(&found[at]);
        let children: Vec<i32> = parents
            .iter()
            .filter(|&&(child, of)| of == parent && !found.iter().any(|held| pid(held) == child))
            .map(|&(child, _)| child)
            .collect();
        let verified: Vec<T> = children.into_iter().filter_map(|child| verify(child, &found[at])).collect();
        found.extend(verified);
        at += 1;
    }
    found
}

/// A pidfd for `pid` if it is Steam's reaper for game `id` (its program
/// `reaper` inside `steam`, not just named so), this user's, in this
/// display session. Everything is read after the pidfd is taken, and
/// the start time read first and last must agree: it was all one process,
/// the one held.
fn verified_reaper(pid: i32, id: &str, ours: &Session, steam: &Path) -> Option<Held> {
    let fd = pidfd(pid)?;
    let started = stat(pid)?.started;
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let program = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let mine = reaper_app(&cmdline).as_deref() == Some(id) && steams_reaper(&program, steam) && our_user(pid) && ours.has(&environ);
    (mine && stat(pid)?.started == started && !exited(&fd)).then_some(Held { pid, fd })
}

/// A pidfd for `pid` if it is this user's and, read after the pidfd was
/// taken, a child of `parent`, still running: so it was `parent`'s child
/// then, not a process that took an old number.
fn verified_child(pid: i32, parent: &Held) -> Option<Held> {
    let fd = pidfd(pid)?;
    let mine = our_user(pid) && stat(pid)?.parent == parent.pid && !exited(&parent.fd);
    mine.then_some(Held { pid, fd })
}

fn pidfd(pid: i32) -> Option<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn signal(fd: &OwnedFd, signal: libc::c_int) {
    unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal, std::ptr::null::<libc::siginfo_t>(), 0) };
}

/// Whether the process a pidfd holds has ended: its pidfd reads as ready.
fn exited(fd: &OwnedFd) -> bool {
    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut poll, 1, 0) > 0 }
}

fn our_user(pid: i32) -> bool {
    let uid = unsafe { libc::getuid() };
    std::fs::read_to_string(format!("/proc/{pid}/status")).ok().and_then(|status| real_uid(&status)) == Some(uid)
}

/// Every process with its parent.
fn parents() -> Vec<(i32, i32)> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
            Some((pid, stat(pid)?.parent))
        })
        .collect()
}

/// The display session a process belongs to: the compositor and the X
/// server its windows go to. A test copy on a display of its own must never
/// end the TV's game.
#[derive(Debug)]
struct Session {
    wayland: Option<String>,
    x: Option<String>,
}

impl Session {
    fn ours() -> Session {
        Session { wayland: std::env::var("WAYLAND_DISPLAY").ok(), x: std::env::var("DISPLAY").ok() }
    }

    /// Whether a process with this environment (`/proc/<pid>/environ`) is
    /// in this session: the same X display (Steam's games draw through
    /// XWayland) and, if it names one, the same compositor.
    fn has(&self, environ: &[u8]) -> bool {
        let var = |name: &str| {
            environ.split(|&byte| byte == 0).find_map(|pair| pair.strip_prefix(format!("{name}=").as_bytes())).map(|value| String::from_utf8_lossy(value).into_owned())
        };
        let wayland = var("WAYLAND_DISPLAY");
        self.x.is_some() && var("DISPLAY") == self.x && (wayland.is_none() || wayland == self.wayland)
    }
}

/// Whether a process's program (`/proc/<pid>/exe`, links resolved) is a
/// `reaper` inside Steam's install `steam` (resolved too):
/// `steamrt64/reaper` or `ubuntu12_32/reaper`. One replaced by an update
/// since it started reads "… (deleted)", and still counts.
fn steams_reaper(program: &Path, steam: &Path) -> bool {
    let text = program.to_string_lossy();
    let program = Path::new(text.strip_suffix(" (deleted)").unwrap_or(&text));
    program.file_name().is_some_and(|name| name == "reaper") && program.starts_with(steam) && !text.contains("/../")
}

/// The game a Steam `reaper` runs, from its command line (arguments split
/// by NULs): `…/reaper SteamLaunch AppId=<id> [Install=1] -- <the game's
/// command>`, as Steam's log shows it under "Game process added". Only a
/// number, never 0.
fn reaper_app(cmdline: &[u8]) -> Option<String> {
    let mut args = cmdline.split(|&byte| byte == 0);
    if args.next()?.rsplit(|&byte| byte == b'/').next() != Some(b"reaper") {
        return None;
    }
    let own: Vec<&[u8]> = args.take_while(|arg| *arg != b"--").collect();
    if !own.contains(&&b"SteamLaunch"[..]) {
        return None;
    }
    let id = std::str::from_utf8(own.iter().find_map(|arg| arg.strip_prefix(b"AppId="))?).ok()?;
    (id.bytes().all(|byte| byte.is_ascii_digit()) && id.bytes().any(|byte| byte != b'0')).then(|| id.to_string())
}

/// What is needed of `/proc/<pid>/stat`.
#[derive(Debug, PartialEq)]
struct Stat {
    parent: i32,
    /// Clock ticks after boot.
    started: u64,
}

fn stat(pid: i32) -> Option<Stat> {
    parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// The name, second and in brackets, may hold spaces and brackets of its
/// own, so fields are counted from its end: the parent is the 4th field,
/// the start the 22nd.
fn parse_stat(text: &str) -> Option<Stat> {
    let (_, rest) = text.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    Some(Stat { parent: fields.get(1)?.parse().ok()?, started: fields.get(19)?.parse().ok()? })
}

/// The real user id in `/proc/<pid>/status` (`Uid:` real, effective, …).
fn real_uid(status: &str) -> Option<u32> {
    status.lines().find_map(|line| line.strip_prefix("Uid:"))?.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reaper_names_its_game() {
        let reaper = |args: &[&str]| reaper_app(args.join("\0").as_bytes());
        let path = "/home/x/.local/share/Steam/steamrt64/reaper";
        let game = ["--", "/games/SteamLinuxRuntime_4/_v2-entry-point", "--verb=waitforexitandrun", "--", "proton"];
        let with = |own: &[&str]| reaper(&[&[path][..], own, &game].concat());
        assert_eq!(with(&["SteamLaunch", "AppId=1478500"]).as_deref(), Some("1478500"));
        assert_eq!(with(&["SteamLaunch", "AppId=2379780", "Install=1"]).as_deref(), Some("2379780"));
        assert_eq!(reaper(&["reaper", "SteamLaunch", "AppId=504230", "--", "game"]).as_deref(), Some("504230"));
        // Not Steam's launch, not a number, or its words only in the game's
        // own command.
        assert_eq!(with(&["AppId=1478500"]), None);
        assert_eq!(with(&["SteamLaunch", "AppId=0"]), None);
        assert_eq!(with(&["SteamLaunch", "AppId=1;reboot"]), None);
        assert_eq!(with(&["SteamLaunch", "AppId="]), None);
        assert_eq!(reaper(&[path, "--", "SteamLaunch", "AppId=1478500"]), None);
        assert_eq!(reaper(&["/usr/bin/notreaper", "SteamLaunch", "AppId=1478500", "--"]), None);
        assert_eq!(reaper(&["sh", "-c", "reaper SteamLaunch AppId=1478500"]), None);
        assert_eq!(reaper_app(b""), None);
    }

    #[test]
    fn only_steams_own_reaper_program_counts() {
        let steam = Path::new("/home/x/.local/share/Steam");
        assert!(steams_reaper(Path::new("/home/x/.local/share/Steam/steamrt64/reaper"), steam));
        assert!(steams_reaper(Path::new("/home/x/.local/share/Steam/ubuntu12_32/reaper"), steam));
        assert!(steams_reaper(Path::new("/home/x/.local/share/Steam/steamrt64/reaper (deleted)"), steam));
        // Named reaper, elsewhere; or Steam's, under another name.
        assert!(!steams_reaper(Path::new("/tmp/reaper"), steam));
        assert!(!steams_reaper(Path::new("/home/x/.local/share/SteamX/reaper"), steam));
        assert!(!steams_reaper(Path::new("/home/x/.local/share/Steam/steamrt64/reaper2"), steam));
        assert!(!steams_reaper(Path::new("/home/x/.local/share/Steam/steamrt64/steam"), steam));
        assert!(!steams_reaper(Path::new("/home/x/.local/share/Steam/../evil/reaper"), steam));
    }

    #[test]
    fn a_reaper_from_another_display_is_not_ours() {
        let tv = Session { wayland: Some("wayland-0".into()), x: Some(":0".into()) };
        assert!(tv.has(b"HOME=/h\0WAYLAND_DISPLAY=wayland-0\0DISPLAY=:0\0"));
        // Steam may leave the compositor out of a game's environment.
        assert!(tv.has(b"DISPLAY=:0\0"));
        // A test copy's nested compositor and its own XWayland.
        assert!(!tv.has(b"WAYLAND_DISPLAY=wayland-1\0DISPLAY=:1\0"));
        assert!(!tv.has(b"WAYLAND_DISPLAY=wayland-1\0DISPLAY=:0\0"));
        assert!(!tv.has(b"DISPLAY=:1\0"));
        // No display named: nothing to tell it by.
        assert!(!tv.has(b"HOME=/h\0"));
        assert!(!Session { wayland: Some("wayland-0".into()), x: None }.has(b"WAYLAND_DISPLAY=wayland-0\0"));
    }

    #[test]
    fn what_hangs_under_an_unverified_process_is_left() {
        // 10 the reaper; 11 and 12 its children; 13 under 11, 14 under 12,
        // 15 under 14; 20 and 21 someone else's.
        let parents = [(11, 10), (12, 10), (13, 11), (14, 12), (15, 14), (20, 1), (21, 20)];
        let all = walk(10, |pid| *pid, &parents, |child, _| Some(child));
        assert_eq!(all, [10, 11, 12, 13, 14, 15]);
        // 12 cannot be vouched for (gone, someone else's, a new parent): 14
        // and 15 go with it.
        let some = walk(10, |pid| *pid, &parents, |child, _| (child != 12).then_some(child));
        assert_eq!(some, [10, 11, 13]);
        // Each child is checked against the parent it was found under.
        let mut asked = Vec::new();
        walk(10, |pid| *pid, &parents, |child, parent| {
            asked.push((child, *parent));
            Some(child)
        });
        assert_eq!(asked, [(11, 10), (12, 10), (13, 11), (14, 12), (15, 14)]);
        // A number seen twice (taken again mid-look) is not walked twice.
        let looped = walk(10, |pid| *pid, &[(11, 10), (10, 11)], |child, _| Some(child));
        assert_eq!(looped, [10, 11]);
    }

    #[test]
    fn a_process_stat_and_status_are_read_safely() {
        let sample = "4242 (crash (handler) x) S 77 4242 4242 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 3 0 98765 1000 100";
        assert_eq!(parse_stat(sample), Some(Stat { parent: 77, started: 98765 }));
        assert_eq!(parse_stat("4242 (x) S 1"), None);
        assert_eq!(parse_stat(""), None);
        for text in crate::fuzz::texts(sample) {
            parse_stat(&text);
        }
        let status = "Name:\treaper\nUmask:\t0022\nState:\tS (sleeping)\nUid:\t1000\t1000\t1000\t1000\nGid:\t100\t100\t100\t100\n";
        assert_eq!(real_uid(status), Some(1000));
        assert_eq!(real_uid("Name:\tx\n"), None);
        for text in crate::fuzz::texts(status) {
            real_uid(&text);
        }
    }

    // Starts real processes and reads them back through /proc: it passes on
    // the machine, but not in the Nix build's sandbox, which stops CI from
    // publishing updates. Run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn a_run_is_found_whole_and_ended_through_its_pidfds() {
        // A stand-in reaper: a shell copied to a folder of its own as
        // `reaper` (that folder standing for Steam's install), with a child
        // of its own, on a display of its own. Only its own tree is looked at.
        // A new folder of its own: `create_dir` fails on anything there.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let made = std::env::temp_dir().join(format!("molcajete-reaper-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&made).unwrap();
        let steam = made.canonicalize().unwrap();
        let program = steam.join("reaper");
        std::fs::copy(Path::new("/bin/sh").canonicalize().unwrap(), &program).unwrap();
        let session = Session { wayland: Some("wayland-molcajete-test".into()), x: Some(":4242".into()) };
        let spawn = || {
            std::process::Command::new(&program)
                .args(["-c", "sleep 30 & wait", "SteamLaunch", "AppId=4242", "--", "game"])
                .env("WAYLAND_DISPLAY", "wayland-molcajete-test")
                .env("DISPLAY", ":4242")
                .spawn()
        };
        // A program just written can be busy for a moment while another
        // test's child still holds it open.
        let mut reaper = (0..50)
            .find_map(|_| match spawn() {
                Err(error) if error.raw_os_error() == Some(libc::ETXTBSY) => {
                    std::thread::sleep(Duration::from_millis(20));
                    None
                }
                started => Some(started.unwrap()),
            })
            .unwrap();
        let pid = reaper.id() as i32;
        // Until its child is up.
        let until = std::time::Instant::now() + Duration::from_secs(10);
        let parents = loop {
            let parents = parents();
            if parents.iter().any(|&(_, parent)| parent == pid) || std::time::Instant::now() > until {
                break parents;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // Not another game's, nor from the TV's display, nor outside Steam.
        assert!(run_at(pid, "4243", &session, &steam, &parents).is_empty());
        assert!(run_at(pid, "4242", &Session { wayland: None, x: Some(":0".into()) }, &steam, &parents).is_empty());
        assert!(run_at(pid, "4242", &session, Path::new("/nowhere"), &parents).is_empty());
        let run = run_at(pid, "4242", &session, &steam, &parents);
        assert_eq!(run.len(), 2, "the reaper and its sleep");
        assert!(run.iter().all(|held| !exited(&held.fd)));
        let found = Found { processes: run };
        let fds: Vec<OwnedFd> = found.processes.iter().map(|held| held.fd.try_clone().unwrap()).collect();
        end(found);
        let _ = reaper.wait();
        assert!(fds.iter().all(exited));
        // Only what it made: its program, then its folder.
        let _ = std::fs::remove_file(&program);
        let _ = std::fs::remove_dir(&made);
    }
}
