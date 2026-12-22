//! Downloads make way while the line is wanted for something on the TV: a
//! Steam game running, or a video that is being streamed (read from a
//! network mount such as infinidysk's, not from the disk). SABnzbd is held
//! to a trickle for as long, then let go again.
//!
//! One thread looks every few seconds. The home screen says when a game is
//! running and the player says when it starts a streamed video; nothing
//! here is asked of them. Only a SABnzbd with a key under Servers is
//! touched, and never by a test copy.
//!
//! Whose limit it is is read from SABnzbd itself, not remembered: this app
//! only ever sets one odd amount (`SLOW`), so a limit of exactly that much
//! is its own, whichever copy set it, and any other is the owner's and is
//! left alone. A copy that ends while holding the limit (an update, a
//! crash) leaves nothing stuck: the next one finds it and lets it go.

use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

use super::{
    poll::sabnzbd,
    servers::{self, Server, Service},
};

/// What SABnzbd is held to meanwhile: enough to keep a download alive,
/// little enough to leave a game its latency and a stream its speed. Just
/// under 2 MB a second, and odd on purpose: nobody types this in SABnzbd,
/// so a limit of exactly this much is this app's.
const SLOW: &str = "2047K";
const SLOW_BYTES: u64 = 2047 * 1024;
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// A new copy waits this long before its first look. Until the home screen
/// has seen the windows it does not know of a game that is already running,
/// and would lift the limit a copy before it set for that game, only to
/// set it again a look later: three seconds of full speed mid-game at
/// every update.
const SETTLE: Duration = Duration::from_secs(6);

static GAMES: AtomicBool = AtomicBool::new(false);
/// The playback that is streaming, or 0.
static STREAM: AtomicU64 = AtomicU64::new(0);
static SLOWED: AtomicBool = AtomicBool::new(false);

/// The home screen saying whether a game is running.
pub fn games_running(running: bool) {
    GAMES.store(running, Ordering::Relaxed);
}

/// The player saying that `playback` reads its video from `source`; says
/// whether that is a network mount.
pub fn playing(playback: u64, source: &str) -> bool {
    let streamed = on_network_mount(source);
    STREAM.store(if streamed { playback } else { 0 }, Ordering::Relaxed);
    streamed
}

/// Whether downloads are being held back now, for the Downloads tab.
pub fn slowed() -> bool {
    SLOWED.load(Ordering::Relaxed)
}

/// Whether `path` is a file on a FUSE mount: read from somewhere else as it
/// plays. A stream address, or a file that is not there, is not.
pub fn on_network_mount(path: &str) -> bool {
    const FUSE: libc::__fsword_t = 0x6573_5546;
    let Ok(path) = std::ffi::CString::new(path) else { return false };
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: statfs fills `stat` from a NUL-terminated path and returns 0
    // when it has.
    let filled = unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } == 0;
    // SAFETY: only read once statfs has filled it.
    filled && unsafe { stat.assume_init() }.f_type == FUSE
}

/// Whether the line is wanted: a game, or a stream that still has the player.
fn wanted(games: bool, stream: u64, owns: impl Fn(u64) -> bool) -> bool {
    games || (stream != 0 && owns(stream))
}

/// The limit SABnzbd has now, in bytes a second (0: none). `None` when it
/// did not say: nothing is changed on a guess.
fn limit(server: &Server) -> Option<u64> {
    let queue = sabnzbd(server, "queue").ok()?;
    read_limit(queue["queue"]["speedlimit_abs"].as_str()?)
}

/// SABnzbd's limit as it writes it: nothing or "0" for none. Rounded up,
/// so a fraction is never taken for no limit, nor for this app's own.
fn read_limit(text: &str) -> Option<u64> {
    if text.trim().is_empty() {
        return Some(0);
    }
    text.trim().parse::<f64>().ok().filter(|limit| limit.is_finite() && *limit >= 0.).map(|limit| limit.ceil() as u64)
}

fn set(server: &Server, slow: bool) -> bool {
    // "0" lifts the limit; a percentage would only mean something with a
    // line speed set in SABnzbd.
    sabnzbd(server, &format!("config&name=speedlimit&value={}", if slow { SLOW } else { "0" })).is_ok_and(|answer| answer["status"].as_bool() == Some(true))
}

/// What a look calls for: `Some(true)` slow it, `Some(false)` let it go,
/// `None` leave it. `limit` is what SABnzbd has now. Only no limit is ever
/// replaced, and only this app's own is ever lifted: the owner's own limit
/// in SABnzbd stays as it is, wanted or not.
fn step(wanted: bool, limit: u64) -> Option<bool> {
    match (wanted, limit) {
        (true, 0) => Some(true),
        (false, SLOW_BYTES) => Some(false),
        _ => None,
    }
}

/// One look. `ours` is whether the limit was this app's at the last look
/// (`None` until SABnzbd has answered once); what it is now is returned.
/// While the line is wanted SABnzbd is asked at every look, since its
/// limit can change under a game: lifted by hand or lost to a restart of
/// SABnzbd, it is put back, and the owner's own, once lifted, makes room
/// for this app's. With nothing wanted and no limit of this app's to let
/// go, SABnzbd is not asked at all.
fn look(server: &Server, wanted: bool, ours: Option<bool>) -> Option<bool> {
    if server.key.is_empty() {
        return None;
    }
    if !wanted && ours == Some(false) {
        return ours;
    }
    let Some(limit) = limit(server) else { return ours };
    Some(match step(wanted, limit) {
        Some(slow) if set(server, slow) => slow,
        _ => limit == SLOW_BYTES,
    })
}

/// Starts looking. Does nothing in a test copy.
pub fn start() {
    if crate::test_copy() {
        return;
    }
    let _ = std::thread::Builder::new().name("downloads-give-way".into()).spawn(|| {
        std::thread::sleep(SETTLE);
        let mut ours = None;
        loop {
            let server = servers::load().resolve(Service::Sabnzbd);
            let wanted = wanted(GAMES.load(Ordering::Relaxed), STREAM.load(Ordering::Relaxed), crate::jellyfin::owns);
            ours = look(&server, wanted, ours);
            SLOWED.store(ours == Some(true), Ordering::Relaxed);
            std::thread::sleep(LOOK_EVERY);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn the_line_is_wanted_by_a_game_or_a_stream_that_still_plays() {
        let owns = |playback: u64| playback == 7;
        assert!(!wanted(false, 0, owns));
        assert!(wanted(true, 0, owns));
        assert!(wanted(false, 7, owns));
        // The stream's video has ended: another playback, or none, has the player.
        assert!(!wanted(false, 6, owns));
    }

    #[test]
    fn the_limit_is_read_as_sabnzbd_writes_it() {
        assert_eq!(read_limit(""), Some(0));
        assert_eq!(read_limit("0"), Some(0));
        assert_eq!(read_limit(" 2096128 "), Some(SLOW_BYTES));
        assert_eq!(read_limit("2096128.0"), Some(SLOW_BYTES));
        // A fraction is neither no limit nor this app's own.
        assert_eq!(read_limit("0.5"), Some(1));
        assert_eq!(read_limit("2096128.5"), Some(SLOW_BYTES + 1));
        // Not a limit at all: nothing is known.
        for text in ["inf", "NaN", "-1", "fast"] {
            assert_eq!(read_limit(text), None, "{text}");
        }
    }

    #[test]
    fn only_its_own_limit_is_ever_lifted() {
        // Wanted, nothing set: slowed. Over, and it is ours: let go.
        assert_eq!(step(true, 0), Some(true));
        assert_eq!(step(false, SLOW_BYTES), Some(false));
        // Nothing to change.
        assert_eq!(step(true, SLOW_BYTES), None);
        assert_eq!(step(false, 0), None);
        // The owner's own limit in SABnzbd: neither replaced nor lifted,
        // even one set while this app was holding its own.
        let owners = 5 * 1024 * 1024;
        assert_eq!(step(true, owners), None);
        assert_eq!(step(false, owners), None);
        // SABnzbd reports what `SLOW` asks for as exactly this many bytes.
        assert_eq!(SLOW, format!("{}K", SLOW_BYTES / 1024));
    }

    /// A stand-in SABnzbd on a port of its own, for a few seconds: it
    /// answers the queue with its limit and takes a new one, as the real
    /// one does. Its address, its limit, and how often it was asked.
    fn sabnzbd_with(limit: u64) -> (Server, Arc<AtomicU64>, Arc<AtomicU64>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Server { url: format!("http://{}", listener.local_addr().unwrap()), key: "0123456789abcdef".into() };
        let (limit, asked) = (Arc::new(AtomicU64::new(limit)), Arc::new(AtomicU64::new(0)));
        let (its_limit, its_asked) = (limit.clone(), asked.clone());
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while std::time::Instant::now() < until {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut request = [0u8; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).to_string();
                its_asked.fetch_add(1, Ordering::Relaxed);
                let body = match request.split_once("name=speedlimit&value=") {
                    Some((_, value)) => {
                        let value = value.split(['&', ' ']).next().unwrap_or("");
                        let bytes = value.strip_suffix('K').map_or(value.parse().unwrap_or(0), |k| k.parse::<u64>().unwrap_or(0) * 1024);
                        its_limit.store(bytes, Ordering::Relaxed);
                        r#"{"status": true}"#.to_string()
                    }
                    // (An answer without the limit, for a stand-in started with u64::MAX.)
                    None if its_limit.load(Ordering::Relaxed) == u64::MAX => r#"{"queue": {"slots": []}}"#.to_string(),
                    None => format!(r#"{{"queue": {{"speedlimit_abs": "{}", "slots": []}}}}"#, its_limit.load(Ordering::Relaxed)),
                };
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (server, limit, asked)
    }

    const OWNERS: u64 = 5 * 1024 * 1024;

    #[test]
    fn downloads_are_slowed_while_the_line_is_wanted_and_let_go_after() {
        let (server, limit, asked) = sabnzbd_with(0);
        // Wanted: slowed, with the amount SABnzbd is asked for.
        let ours = look(&server, true, None);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(true), SLOW_BYTES));
        // Lifted meanwhile (by hand, or SABnzbd started again): put back.
        limit.store(0, Ordering::Relaxed);
        let ours = look(&server, true, ours);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(true), SLOW_BYTES));
        // Over: let go, and then SABnzbd is left alone.
        let ours = look(&server, false, ours);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(false), 0));
        let before = asked.load(Ordering::Relaxed);
        assert_eq!(look(&server, false, ours), Some(false));
        assert_eq!(asked.load(Ordering::Relaxed), before);
    }

    #[test]
    fn a_limit_left_by_a_copy_that_ended_is_taken_up_or_let_go() {
        // Nothing wants the line: the leftover limit is lifted.
        let (server, limit, _) = sabnzbd_with(SLOW_BYTES);
        assert_eq!((look(&server, false, None), limit.load(Ordering::Relaxed)), (Some(false), 0));
        // The game that copy slowed for still runs: the limit is kept as
        // this copy's own, and let go when the game ends.
        let (server, limit, _) = sabnzbd_with(SLOW_BYTES);
        let ours = look(&server, true, None);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(true), SLOW_BYTES));
        assert_eq!((look(&server, false, ours), limit.load(Ordering::Relaxed)), (Some(false), 0));
    }

    #[test]
    fn the_owners_own_limit_is_never_touched() {
        // Set in SABnzbd before: not replaced while wanted, not lifted after.
        let (server, limit, _) = sabnzbd_with(OWNERS);
        let ours = look(&server, true, None);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(false), OWNERS));
        assert_eq!((look(&server, false, ours), limit.load(Ordering::Relaxed)), (Some(false), OWNERS));
        // Set in SABnzbd while this app held its own: theirs now, and it
        // stays, while the line is wanted and after.
        let (server, limit, _) = sabnzbd_with(0);
        let ours = look(&server, true, None);
        limit.store(OWNERS, Ordering::Relaxed);
        let ours = look(&server, true, ours);
        assert_eq!((ours, limit.load(Ordering::Relaxed)), (Some(false), OWNERS));
        assert_eq!((look(&server, false, ours), limit.load(Ordering::Relaxed)), (Some(false), OWNERS));
        // Once the owner lifts theirs under a game, this app's takes its place.
        limit.store(0, Ordering::Relaxed);
        assert_eq!((look(&server, true, ours), limit.load(Ordering::Relaxed)), (Some(true), SLOW_BYTES));
    }

    #[test]
    fn a_sabnzbd_that_does_not_answer_or_has_no_key_changes_nothing() {
        // No key: never asked, nothing known, nothing held.
        let (mut server, limit, asked) = sabnzbd_with(SLOW_BYTES);
        server.key.clear();
        assert_eq!(look(&server, false, None), None);
        assert_eq!(look(&server, true, Some(true)), None);
        assert_eq!((asked.load(Ordering::Relaxed), limit.load(Ordering::Relaxed)), (0, SLOW_BYTES));
        // Not there: what was known stays, to be looked at again.
        let gone = Server { url: "http://127.0.0.1:1".into(), key: "0123456789abcdef".into() };
        assert_eq!(look(&gone, true, None), None);
        assert_eq!(look(&gone, false, Some(true)), Some(true));
        // An answer that does not say what the limit is: nothing is set.
        let (server, limit, _) = sabnzbd_with(u64::MAX);
        assert_eq!((look(&server, true, None), limit.load(Ordering::Relaxed)), (None, u64::MAX));
    }

    #[test]
    fn a_file_on_this_disk_is_not_a_stream() {
        assert!(!on_network_mount("/"));
        assert!(!on_network_mount("/nowhere/at/all.mkv"));
        assert!(!on_network_mount("http://localhost:8096/Videos/1/stream?static=true"));
        assert!(!on_network_mount("bad\0path"));
    }
}
