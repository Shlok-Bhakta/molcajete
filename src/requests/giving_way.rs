//! Downloads make way while the line is wanted for something on the TV: a
//! Steam game running, or a video that is being streamed (read from a
//! network mount such as infinidysk's, not from the disk). SABnzbd is held
//! to a trickle for as long, then let go again.
//!
//! One thread looks every few seconds. The home screen says when a game is
//! running and the player says when it starts a streamed video; nothing
//! here is asked of them. Only a SABnzbd with a key under Servers is
//! touched, and never by a test copy.

use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

use super::{
    api,
    servers::{self, Server, Service},
};

/// What SABnzbd is held to meanwhile: enough to keep a download alive,
/// little enough to leave a game its latency and a stream its speed.
const SLOW: &str = "2M";
const SLOW_BYTES: u64 = 2 * 1024 * 1024;
const LOOK_EVERY: Duration = Duration::from_secs(3);

static GAMES: AtomicBool = AtomicBool::new(false);
/// The playback that is streaming, or 0.
static STREAM: AtomicU64 = AtomicU64::new(0);
static SLOWED: AtomicBool = AtomicBool::new(false);

/// The home screen saying whether a game is running.
pub fn games_running(running: bool) {
    GAMES.store(running, Ordering::Relaxed);
}

/// The player saying that `playback` reads its video from `source`.
pub fn playing(playback: u64, source: &str) {
    STREAM.store(if on_network_mount(source) { playback } else { 0 }, Ordering::Relaxed);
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

fn sabnzbd(server: &Server, query: &str) -> Option<serde_json::Value> {
    let url = format!("{}/api?output=json&apikey={}&{query}", server.url, api::encode(&server.key));
    api::agent().get(&url).call().ok()?.body_mut().read_json().ok()
}

/// The limit SABnzbd has now, in bytes a second (0: none).
fn limit(server: &Server) -> Option<u64> {
    let queue = sabnzbd(server, "mode=queue&limit=0")?;
    let text = queue["queue"]["speedlimit_abs"].as_str().unwrap_or("0").trim().to_string();
    Some(text.parse::<f64>().unwrap_or(0.).max(0.) as u64)
}

fn set(server: &Server, slow: bool) -> bool {
    // "0" lifts the limit; a percentage would only mean something with a
    // line speed set in SABnzbd.
    sabnzbd(server, &format!("mode=config&name=speedlimit&value={}", if slow { SLOW } else { "0" })).is_some_and(|answer| answer["status"].as_bool() == Some(true))
}

/// What to do on a look: `Some(true)` slow it, `Some(false)` let it go,
/// `None` leave it. `held` is whether this app slowed it; `limit` is what
/// SABnzbd has now. A limit this app did not set is someone else's (the
/// owner's own, in SABnzbd) and is never lifted, except the one left by a
/// copy of this app that ended while holding it.
fn step(wanted: bool, held: bool, limit: u64, first_look: bool) -> Option<bool> {
    match (wanted, held) {
        (true, false) if limit == 0 => Some(true),
        (false, true) => Some(false),
        (false, false) if first_look && limit == SLOW_BYTES => Some(false),
        _ => None,
    }
}

/// Starts looking. Does nothing in a test copy.
pub fn start() {
    if crate::test_copy() {
        return;
    }
    let _ = std::thread::Builder::new().name("downloads-give-way".into()).spawn(|| {
        let mut held = false;
        let mut first_look = true;
        loop {
            let server = servers::load().resolve(Service::Sabnzbd);
            let wanted = wanted(GAMES.load(Ordering::Relaxed), STREAM.load(Ordering::Relaxed), crate::jellyfin::owns);
            // SABnzbd is only asked when something would change. (While the
            // line is wanted and its limit is someone else's, that is every
            // look: the limit may be lifted meanwhile.)
            if !server.key.is_empty()
                && (first_look || wanted != held)
                && let Some(limit) = limit(&server)
            {
                if let Some(slow) = step(wanted, held, limit, first_look)
                    && set(&server, slow)
                {
                    held = slow;
                }
                first_look = false;
            }
            SLOWED.store(held, Ordering::Relaxed);
            std::thread::sleep(LOOK_EVERY);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn only_its_own_limit_is_ever_lifted() {
        // Wanted, nothing set: slowed. Over, and it was ours: let go.
        assert_eq!(step(true, false, 0, false), Some(true));
        assert_eq!(step(false, true, SLOW_BYTES, false), Some(false));
        // Nothing to change.
        assert_eq!(step(true, true, SLOW_BYTES, false), None);
        assert_eq!(step(false, false, 0, false), None);
        // The owner's own limit in SABnzbd: neither replaced nor lifted.
        assert_eq!(step(true, false, 5 * 1024 * 1024, false), None);
        assert_eq!(step(false, false, 5 * 1024 * 1024, true), None);
        // Left behind by a copy that ended while holding it: lifted at the
        // first look, and only then.
        assert_eq!(step(false, false, SLOW_BYTES, true), Some(false));
        assert_eq!(step(false, false, SLOW_BYTES, false), None);
    }

    #[test]
    fn a_file_on_this_disk_is_not_a_stream() {
        assert!(!on_network_mount("/"));
        assert!(!on_network_mount("/nowhere/at/all.mkv"));
        assert!(!on_network_mount("http://localhost:8096/Videos/1/stream?static=true"));
        assert!(!on_network_mount("bad\0path"));
    }
}
