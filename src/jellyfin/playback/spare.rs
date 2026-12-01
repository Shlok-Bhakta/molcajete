//! The spare mpv, waiting out of sight while the home screen is up, so a
//! video starts without first starting a player. It closes while a game or
//! an app has had the screen for a minute, and opens again on coming home.

use super::*;

/// A spare mpv, kept open while the home screen waits so a video chosen
/// there skips starting a process (100 to 700 ms, more under load) and
/// opening the GPU (300 ms or more). It is idle with its window minimized
/// and no sound until a video is handed to it. At most one, and only while
/// no video wants the player (it holds the player slot like any mpv) and
/// it is not resting (`rest_spare_player`).
pub(super) enum Spare {
    None,
    /// On its way: a video chosen now waits for it rather than start a
    /// second mpv that would wait for its slot.
    Starting,
    /// Open; the video handed to it goes down `hand`.
    Ready { mpv: std::sync::Arc<Mpv>, hand: mpsc::Sender<(Video, String, String)> },
}

pub(super) static SPARE: (Mutex<Spare>, std::sync::Condvar) = (Mutex::new(Spare::None), std::sync::Condvar::new());
/// Set once the home screen has a Jellyfin session: only then is a spare kept.
pub(super) static SPARE_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Set while a game or an app has had the screen for a while: no spare is
/// kept then, so its memory (about 230 MB, and 260 MB on the graphics
/// card) is the game's.
pub(super) static SPARE_RESTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// How many ready spares a rest has closed: a spare's thread tells from it
/// that it was closed, not that it died.
pub(super) static REST_DROPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Numbers the spares' sockets.
pub(super) static SPARES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps a spare mpv open from now on (except while it rests), for the
/// videos chosen on the home screen. Not in a test copy, which plays nothing.
pub fn keep_spare_player() {
    if crate::dry_launch() || SPARE_WANTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    start_spare();
}

/// Closes the spare while something else has had the screen for a while
/// (`true`), or keeps one again (`false`): the home screen is back, and a
/// video may be chosen.
pub fn rest_spare_player(resting: bool) {
    if SPARE_RESTING.swap(resting, std::sync::atomic::Ordering::Relaxed) == resting {
        return;
    }
    if !resting {
        return start_spare();
    }
    let (spare, changed) = &SPARE;
    let mut held = spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Its hand dropped, its thread closes it. One on its way closes once it
    // answers (`run_spare`).
    if matches!(*held, Spare::Ready { .. }) {
        *held = Spare::None;
        REST_DROPS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        changed.notify_all();
    }
}

/// Starts a spare, unless one is open or on its way, or a video wants the
/// player, or the spare is resting. Its thread then follows it until it exits, which a spare must
/// (see `spawn_mpv`).
pub(super) fn start_spare() {
    if !SPARE_WANTED.load(std::sync::atomic::Ordering::Relaxed) || SPARE_RESTING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    {
        let mut spare = SPARE.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !matches!(*spare, Spare::None) || player_wanted() {
            return;
        }
        *spare = Spare::Starting;
    }
    std::thread::spawn(run_spare);
}

pub(super) fn set_spare(to: Spare) {
    let (spare, changed) = &SPARE;
    *spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = to;
    changed.notify_all();
}

/// Forgets `mpv` as the spare, if it is it, so nothing is handed to it.
pub(super) fn drop_spare(mpv: &std::sync::Arc<Mpv>) {
    let (spare, changed) = &SPARE;
    let mut spare = spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if matches!(&*spare, Spare::Ready { mpv: open, .. } if std::sync::Arc::ptr_eq(open, mpv)) {
        *spare = Spare::None;
        changed.notify_all();
    }
}

/// The spare's thread: opens it, if the player slot is free (an mpv still
/// closing frees it later, and its reaper starts a spare then), waits for
/// a video, and plays it like any other.
pub(super) fn run_spare() {
    if !take_free_slot() {
        return set_spare(Spare::None);
    }
    let socket = player_socket(&format!("spare-{}", SPARES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_file(&socket);
    let born = Instant::now();
    let child = match spawn_mpv(&socket, true) {
        Ok(child) => child,
        Err(error) => {
            eprintln!("molcajete: could not start a spare mpv: {error}");
            free_player_slot();
            set_spare(Spare::None);
            return retry_spare(Duration::ZERO);
        }
    };
    let mpv = Mpv::new(child.id());
    let (gone, on_exit) = reap(child, &mpv, &socket);
    let stream = connect(&mpv, &socket, &gone);
    // Offered only once it answers: a video chosen meanwhile waits for it,
    // and one chosen if it never does starts an mpv of its own.
    // The rest closings counted when it was offered, and whether it was not
    // offered at all for resting: its end tells a closing from a death.
    let mut drops = REST_DROPS.load(std::sync::atomic::Ordering::Relaxed);
    let mut closed_for_rest = false;
    let first = if stream.is_some() {
        let (hand, handed) = mpsc::channel();
        // Not if it has already exited: its reaper, which says so first,
        // has looked for it as the spare and found nothing to drop.
        let (spare, changed) = &SPARE;
        let mut held = spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Nor while resting: its hand dropped, it closes at once.
        let resting = SPARE_RESTING.load(std::sync::atomic::Ordering::Relaxed);
        drops = REST_DROPS.load(std::sync::atomic::Ordering::Relaxed);
        closed_for_rest = resting;
        *held = if gone.load(std::sync::atomic::Ordering::Relaxed) || resting { Spare::None } else { Spare::Ready { mpv: mpv.clone(), hand } };
        changed.notify_all();
        drop(held);
        // Waits here until a video is handed over, or the spare is dropped
        // (it died).
        handed.recv().ok()
    } else {
        set_spare(Spare::None);
        None
    };
    let used = first.is_some();
    run(&mpv, stream, first, &gone, on_exit);
    let rested = closed_for_rest || REST_DROPS.load(std::sync::atomic::Ordering::Relaxed) != drops;
    match after_spare(used, rested, SPARE_RESTING.load(std::sync::atomic::Ordering::Relaxed)) {
        AfterSpare::Successor => {
            SPARE_DEATHS.store(0, std::sync::atomic::Ordering::Relaxed);
            start_spare();
        }
        AfterSpare::Retry => retry_spare(born.elapsed()),
        AfterSpare::Wait => {}
    }
}

/// What follows a spare's end.
#[derive(Debug, PartialEq)]
pub(super) enum AfterSpare {
    /// Another, now.
    Successor,
    /// Another after a pause, longer for each quick death in a row.
    Retry,
    /// None until the rest ends (`rest_spare_player`).
    Wait,
}

/// What follows a spare that ended, `used` for a video or not, `rested`
/// (closed by a rest) or not, with the spare resting now or not. One used,
/// even if stopped before its video loaded, gets a successor (the reaper
/// only sees videos that loaded). One that died unused (mpv crashed or was
/// killed) is tried again after a pause. One closed to rest waits for the
/// rest to end, or, if it has already ended (home came back while it was
/// still closing, and a new spare found the player slot taken), is followed
/// at once rather than counted as a death.
pub(super) fn after_spare(used: bool, rested: bool, resting: bool) -> AfterSpare {
    match (used, rested, resting) {
        (true, ..) => AfterSpare::Successor,
        (false, _, true) => AfterSpare::Wait,
        (false, true, false) => AfterSpare::Successor,
        (false, false, false) => AfterSpare::Retry,
    }
}

/// Spares that died within a minute of starting, in a row.
static SPARE_DEATHS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Starts another spare after one died unused, or could not be started:
/// after 5 seconds, twice as long for each one in a row that died within a
/// minute of starting, and never more than 10 minutes, so an mpv that
/// cannot start is not started over and over.
fn retry_spare(lived: Duration) {
    let deaths = if lived >= Duration::from_secs(60) {
        SPARE_DEATHS.store(0, std::sync::atomic::Ordering::Relaxed);
        0
    } else {
        SPARE_DEATHS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    };
    let wait = spare_wait(deaths);
    eprintln!("molcajete: the spare mpv is gone; another in {} s", wait.as_secs());
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        start_spare();
    });
}

/// How long to wait before the next spare after `deaths` quick deaths in a row.
pub(super) fn spare_wait(deaths: u32) -> Duration {
    Duration::from_secs(5).saturating_mul(1 << deaths.min(8)).min(Duration::from_secs(600))
}

/// Hands `video` to the spare mpv, waiting for one on its way. Gives it
/// back when there is no spare, to start an mpv for it.
pub(super) fn hand_to_spare(video: Video, source: String, options: String) -> Option<(Video, String, String)> {
    let (spare, changed) = &SPARE;
    let playback = video.playback;
    let (mpv, hand) = {
        let held = spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (mut held, _) = changed
            // A spare on its way settles once it answers or its socket wait
            // runs out, as a new mpv's would.
            .wait_timeout_while(held, SOCKET_WAIT, |spare| matches!(spare, Spare::Starting))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Spare::Ready { mpv, .. } = &*held else { return Some((video, source, options)) };
        // Claimed while the spare is held, so a newer video never finds it
        // missing for a moment.
        let ours = CURRENT_PLAYER.lock().is_ok_and(|mut current| match current.as_mut() {
            Some((owner, slot)) if *owner == playback && slot.is_none() => {
                *slot = Some(mpv.clone());
                true
            }
            _ => false,
        });
        if !ours {
            // Stopped, or another video chosen, meanwhile: the spare stays one.
            drop(held);
            video.give_up();
            return None;
        }
        match std::mem::replace(&mut *held, Spare::None) {
            Spare::Ready { mpv, hand } => (mpv, hand),
            _ => unreachable!("checked above"),
        }
    };
    crate::timing::note(|| format!("play {playback}: handed to the spare mpv"));
    (video.on_event)(playback, PlayerEvent::Minimized);
    match hand.send((video, source, options)) {
        Ok(()) => None,
        // Its thread has finished (the spare died): start a new one.
        Err(mpsc::SendError((video, source, options))) => {
            if let Ok(mut current) = CURRENT_PLAYER.lock()
                && let Some((owner, slot)) = current.as_mut()
                && *owner == playback
                && slot.as_ref().is_some_and(|open| std::sync::Arc::ptr_eq(open, &mpv))
            {
                *slot = None;
            }
            Some((video, source, options))
        }
    }
}
