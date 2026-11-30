//! Playing in mpv: one player at a time, its controls over a socket, the
//! next episode queued in the same window, and progress reported back to
//! Jellyfin.

use super::*;

/// The mpv window's app id, so the home screen can tell when it is in front.
pub const PLAYER_APP_ID: &str = "mpv";

/// The playback that owns the player (a number from `NEXT_PLAYBACK`) and its
/// mpv once there is one, so there is only ever one: a new video is loaded
/// into the mpv already open (or the old player is closed first, if it is
/// going), and stopping works even if its socket is gone.
pub(super) static CURRENT_PLAYER: std::sync::Mutex<Option<(u64, Option<std::sync::Arc<Mpv>>)>> = std::sync::Mutex::new(None);
pub(super) static NEXT_PLAYBACK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The player slot: busy from the moment an mpv is about to be spawned until
/// it has been reaped, with its process once there is one. A new player waits
/// for it to be free, so two mpv processes never overlap (they would fight
/// over the screen and the sound). Reaping does not wait on Jellyfin.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Slot {
    busy: bool,
    pid: Option<u32>,
}

pub(super) static PLAYER_BUSY: (std::sync::Mutex<Slot>, std::sync::Condvar) =
    (std::sync::Mutex::new(Slot { busy: false, pid: None }), std::sync::Condvar::new());

/// How long an old player gets to quit when asked before it is killed.
pub(super) const QUIT_GRACE: Duration = Duration::from_millis(500);
/// How often a player being ended is looked for in `/proc`.
pub(super) const EXIT_POLL: Duration = Duration::from_millis(50);
/// How long a new video waits for the old player to be gone. It is killed
/// after `QUIT_GRACE` and reaped at once, so this is only reached when it is
/// stuck (in the kernel, under heavy disk load): it is killed once more and
/// given `SLOT_LAST_WAIT`, then the new video gives up rather than wait for
/// ever with nothing on screen.
pub(super) const SLOT_WAIT: Duration = Duration::from_secs(3);
pub(super) const SLOT_LAST_WAIT: Duration = Duration::from_secs(1);
/// How long a new mpv gets to open its control socket. Under heavy disk load
/// it can take several seconds. The video is loaded through the socket, so
/// an mpv that never opens one is given up on.
pub(super) const SOCKET_WAIT: Duration = Duration::from_secs(15);
/// How long a command to mpv may take to write before mpv is taken for stuck.
pub(super) const WRITE_WAIT: Duration = Duration::from_millis(500);
/// How long an mpv waits with nothing to play (the end of a file, with no
/// next episode sent) before it closes by itself. The home screen normally
/// closes it at once; this is only for when nobody does.
pub(super) const IDLE_QUIT: Duration = Duration::from_secs(5);

/// Jellyfin reports go out in playback order: one playback's reports wait
/// until the previous playback's final report is done, so an old stop can
/// never land after a newer playback's position. (last registered, last done)
pub(super) static REPORT_ORDER: (std::sync::Mutex<(u64, u64)>, std::sync::Condvar) =
    (std::sync::Mutex::new((0, 0)), std::sync::Condvar::new());

/// Starts the reporting thread for `playback`: it sends each report it is
/// given, in order, after the previous playback's reports, then `Stopped`.
pub(super) fn reporter(
    playback: u64,
    item: String,
    session: Session,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
) -> std::sync::mpsc::Sender<Report> {
    let (send, reports) = std::sync::mpsc::channel::<Report>();
    let previous = {
        let mut state = REPORT_ORDER.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::replace(&mut state.0, playback)
    };
    std::thread::spawn(move || {
        let (order, changed) = &REPORT_ORDER;
        {
            let mut state = order.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            while state.1 != previous {
                state = changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        }
        let mut waiting: Vec<Report> = Vec::new();
        loop {
            if waiting.is_empty() {
                match reports.recv() {
                    Ok(report) => waiting.push(report),
                    Err(_) => break,
                }
            }
            // Whatever piled up while the last one was out (a slow server):
            // only what is still news goes, looked at again before each.
            waiting.extend(reports.try_iter());
            waiting = still_news(waiting);
            let (path, position, paused) = waiting.remove(0);
            let ticks = (position * 10_000_000.) as u64;
            let body = json!({ "ItemId": item, "PositionTicks": ticks, "IsPaused": paused, "CanSeek": true, "PlayMethod": "DirectPlay" });
            send_report(path, &session.token, body);
        }
        order.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).1 = playback;
        changed.notify_all();
        on_event(playback, PlayerEvent::Stopped);
    });
    send
}

/// A report to Jellyfin: the endpoint, the position in seconds and whether
/// it is paused.
pub(super) type Report = (&'static str, f64, bool);

pub(super) const PLAYING: &str = "/Sessions/Playing";
pub(super) const PROGRESS: &str = "/Sessions/Playing/Progress";
pub(super) const STOPPED: &str = "/Sessions/Playing/Stopped";

/// How long a report may take. Jellyfin paged out to swap can take 10 s or
/// more to answer the first request, and a report cut off is lost.
pub(super) const REPORT_WAIT: Duration = Duration::from_secs(30);
/// Pauses between tries of a report that must arrive: the start, and above
/// all the stop with the final position, which "Continue watching" and
/// "Next up" are made from.
pub(super) const REPORT_RETRIES: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];

/// Of the reports waiting to go, those still worth sending, in order: a
/// progress report is stale once any later report is waiting (the stop
/// carries the final position anyway).
pub(super) fn still_news(waiting: Vec<Report>) -> Vec<Report> {
    let last = waiting.len().saturating_sub(1);
    waiting.into_iter().enumerate().filter(|(at, (path, _, _))| *path != PROGRESS || *at == last).map(|(_, report)| report).collect()
}

/// Sends one report. A progress report is tried once, since another comes
/// soon; the start and the stop are tried again after `REPORT_RETRIES`.
pub(super) fn send_report(path: &'static str, token: &str, body: Value) {
    let retries: &[Duration] = if path == PROGRESS { &[] } else { &REPORT_RETRIES };
    let mut pauses = retries.iter();
    loop {
        match post_within(path, Some(token), body.clone(), REPORT_WAIT) {
            Ok(_) => return,
            Err(error) => match pauses.next() {
                Some(pause) => {
                    eprintln!("molcajete: could not report playback ({path}), trying again: {error}");
                    std::thread::sleep(*pause);
                }
                None => return eprintln!("molcajete: could not report playback ({path}): {error}"),
            },
        }
    }
}

/// Waits for the player slot and takes it. False when it stayed busy (the old
/// player would not die), or the video stopped being `wanted` meanwhile: the
/// caller must not start mpv then.
pub(super) fn take_player_slot(wanted: impl Fn() -> bool) -> bool {
    take_slot_within(SLOT_WAIT, SLOT_LAST_WAIT, wanted)
}

pub(super) fn take_slot_within(first: Duration, last: Duration, wanted: impl Fn() -> bool) -> bool {
    let (slot, changed) = &PLAYER_BUSY;
    let wait = |slot: std::sync::MutexGuard<'static, Slot>, length: Duration| {
        let (slot, _) = changed
            .wait_timeout_while(slot, length, |slot| slot.busy)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot
    };
    let mut held = wait(slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), first);
    if held.busy {
        // What holds it may be a newer video's player: only a video still
        // wanted kills a stuck one.
        if !wanted() {
            return false;
        }
        if let Some(pid) = held.pid {
            kill_mpv(pid);
        }
        held = wait(held, last);
    }
    if held.busy {
        return false;
    }
    *held = Slot { busy: true, pid: None };
    true
}

/// Notes the mpv now holding the slot, so a stuck one can be found.
pub(super) fn slot_holder(pid: u32) {
    PLAYER_BUSY.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).pid = Some(pid);
}

/// Takes the player slot if it is free now, without waiting or killing:
/// for a spare, which must never get in a video's way.
pub(super) fn take_free_slot() -> bool {
    let mut slot = PLAYER_BUSY.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.busy {
        return false;
    }
    *slot = Slot { busy: true, pid: None };
    true
}

pub(super) fn free_player_slot() {
    let (slot, changed) = &PLAYER_BUSY;
    *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Slot::default();
    changed.notify_all();
}

/// mpv's exit code when it quits because it was asked to, so a stopped
/// player can be told apart from one that reached the end of its file (0).
pub(super) const QUIT_ASKED: i32 = 4;

/// Whether process `pid` has gone (been reaped) within `limit`, looking every
/// `EXIT_POLL`. Returns as soon as it has, so a player that quits at once is
/// not waited on.
pub(super) fn gone_within(pid: u32, limit: Duration) -> bool {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let start = Instant::now();
    loop {
        if !proc.exists() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(EXIT_POLL.min(limit.saturating_sub(start.elapsed())));
    }
}

/// Kills `pid` if it is still an mpv: by the time this runs it may have been
/// reaped and its number given to something else. A zombie ignores it.
pub(super) fn kill_mpv(pid: u32) {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if name.trim() == "mpv" {
        // SAFETY: kill only sends a signal.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
    }
}

/// Asks a player to quit over its socket and kills it if it has not gone
/// after `QUIT_GRACE`. Its own thread reaps it.
pub(super) fn end_player(mpv: &Mpv) {
    if !mpv.send(&json!(["quit", QUIT_ASKED])) || !gone_within(mpv.pid, QUIT_GRACE) {
        kill_mpv(mpv.pid);
    }
}

/// Ends the player this app started, if any. A playback still starting
/// sees it has been given up and does not start mpv.
pub fn stop_player() {
    let Some((_, mpv)) = CURRENT_PLAYER.lock().ok().and_then(|mut current| current.take()) else { return };
    if let Some(mpv) = mpv {
        std::thread::spawn(move || end_player(&mpv));
    }
}

/// Whether a video is starting or playing: true from the press that starts
/// one until its mpv has exited (or it was stopped before mpv started).
pub fn player_wanted() -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.is_some())
}

/// Whether an mpv is open that a new video would be loaded into.
pub fn player_open() -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.as_ref().is_some_and(|(_, mpv)| mpv.is_some()))
}

/// Whether `playback` still owns the player.
pub(super) fn owns(playback: u64) -> bool {
    CURRENT_PLAYER.lock().is_ok_and(|current| current.as_ref().is_some_and(|(owner, _)| *owner == playback))
}

/// Each mpv gets its own control socket, named after the playback that
/// started it (or the spare it is), so a command can only ever reach the
/// player it was meant for.
pub(super) fn player_socket(name: &str) -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    dir.join(format!("molcajete-mpv-{name}.sock"))
}

/// One mpv process. It stays open from one episode to the next: the next one
/// is loaded into it, so its full-screen window is never closed and opened
/// again (which showed the home screen in between), and Jellyfin hears the
/// first episode stop and the next one start, in that order.
pub struct Mpv {
    pid: u32,
    /// The playback of the last video loaded into it.
    last_load: std::sync::atomic::AtomicU64,
    /// Commands go over this connection; the reader hears mpv's replies.
    writer: Mutex<Option<UnixStream>>,
    queue: Mutex<Queue>,
}

#[derive(Default)]
pub(super) struct Queue {
    /// mpv has exited, or is being closed: nothing more can be loaded into it.
    gone: bool,
    /// Videos sent to mpv, each taking over at its next `start-file`.
    waiting: std::collections::VecDeque<Video>,
    /// How many have been sent, so an idle mpv knows if one came since.
    loads: u64,
}

/// A video sent to mpv: its playback, and where its reports and events go.
pub(super) struct Video {
    playback: u64,
    /// mpv's playlist entry for it, from its answer to the load.
    entry: Option<i64>,
    start: f64,
    choice: Option<crate::choices::Choice>,
    reports: std::sync::mpsc::Sender<Report>,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
}

impl Video {
    /// It never started (given up on before mpv opened it, or mpv went):
    /// its controls can go, and there is nothing to tell Jellyfin.
    fn give_up(self) {
        (self.on_event)(self.playback, PlayerEvent::Exited { finished: false });
    }
}

/// What came of asking mpv to play a video.
pub(super) enum Load {
    Sent,
    /// mpv has gone, is closing, or does not answer.
    Gone(Video),
    /// The player is no longer this video's: stopped, or another chosen.
    Superseded(Video),
}

impl Mpv {
    fn new(pid: u32) -> std::sync::Arc<Mpv> {
        std::sync::Arc::new(Mpv {
            pid,
            last_load: std::sync::atomic::AtomicU64::new(0),
            writer: Mutex::new(None),
            queue: Mutex::new(Queue::default()),
        })
    }

    fn send(&self, command: &Value) -> bool {
        self.write(&json!({ "command": command }))
    }

    fn write(&self, message: &Value) -> bool {
        let mut writer = self.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        writer.as_mut().is_some_and(|out| out.write_all(format!("{message}\n").as_bytes()).is_ok())
    }

    /// Has mpv open `source` for `video`, replacing what it plays, if the
    /// player is still that video's. The check and the load are one step
    /// under the queue lock, so an older video's load can never land after
    /// a newer one's. The answer (its playlist entry, or an error) comes to
    /// the reader, tagged with the playback's number.
    fn load(self: &std::sync::Arc<Self>, video: Video, source: &str, options: &str) -> Load {
        let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if queue.gone {
            return Load::Gone(video);
        }
        let ours = CURRENT_PLAYER.lock().is_ok_and(|mut current| match current.as_mut() {
            Some((owner, slot)) if *owner == video.playback && slot.as_ref().is_none_or(|open| std::sync::Arc::ptr_eq(open, self)) => {
                *slot = Some(self.clone());
                true
            }
            _ => false,
        });
        if !ours {
            return Load::Superseded(video);
        }
        let load = json!({ "command": ["loadfile", source, "replace", -1, options], "request_id": video.playback });
        if !self.write(&load) {
            // Not answering: it is closed, and nothing else may be loaded
            // into it meanwhile.
            queue.gone = true;
            return Load::Gone(video);
        }
        self.last_load.store(video.playback, std::sync::atomic::Ordering::Relaxed);
        queue.waiting.push_back(video);
        queue.loads += 1;
        Load::Sent
    }

    /// Whether the player has this mpv: its video, or one being handed it.
    fn kept(self: &std::sync::Arc<Self>) -> bool {
        CURRENT_PLAYER.lock().is_ok_and(|current| {
            current.as_ref().is_some_and(|(_, open)| open.as_ref().is_some_and(|open| std::sync::Arc::ptr_eq(open, self)))
        })
    }

    /// The player's playback number, while it has this mpv.
    fn owner(self: &std::sync::Arc<Self>) -> Option<u64> {
        CURRENT_PLAYER.lock().ok().and_then(|current| match current.as_ref() {
            Some((owner, Some(open))) if std::sync::Arc::ptr_eq(open, self) => Some(*owner),
            _ => None,
        })
    }

    /// Closes mpv unless the player has it (a newer video was handed it).
    /// Deciding and marking it gone are one step under the queue lock, so no
    /// load can slip in between. True when it was kept.
    fn close_unless_kept(self: &std::sync::Arc<Self>) -> bool {
        let kept = {
            let mut queue = self.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let kept = self.kept();
            queue.gone |= !kept;
            kept
        };
        if !kept {
            end_player(self);
        }
        kept
    }

    /// Closes mpv after `IDLE_QUIT` unless something is loaded into it, or a
    /// newer video is handed it, meanwhile; once it decides, nothing more can
    /// be loaded (see `Queue::gone`). Called with the queue locked.
    fn close_when_idle(self: &std::sync::Arc<Self>, queue: &Queue) {
        let (loads, owner, mpv) = (queue.loads, self.owner(), self.clone());
        std::thread::spawn(move || {
            std::thread::sleep(IDLE_QUIT);
            let idle = {
                let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                // A newer video handed it but not yet loaded is on its way.
                let now = mpv.owner();
                let handing_over = now.is_some_and(|owner| owner > mpv.last_load.load(std::sync::atomic::Ordering::Relaxed));
                let idle = !queue.gone && queue.loads == loads && queue.waiting.is_empty() && now == owner && !handing_over;
                queue.gone |= idle;
                idle
            };
            if idle {
                end_player(&mpv);
            }
        });
    }
}

/// mpv's options for one file, quoted as `%length%value` so commas and
/// brackets in a title cannot break them up: where to start, the title, and
/// the tracks picked for the show (choices.rs). They apply to that file only.
pub(super) fn file_options(start: u64, title: &str, picks: &[(&str, String)]) -> String {
    let quote = |value: &str| format!("%{}%{value}", value.len());
    let mut options = vec![format!("start={}", quote(&start.to_string())), format!("force-media-title={}", quote(title))];
    options.extend(picks.iter().map(|(option, value)| format!("{option}={}", quote(value))));
    options.join(",")
}

/// What the player overlay needs to know, sent as it changes.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    /// Where the video is. The first one comes once mpv is really playing
    /// (it has a position), so it also says the video has started.
    Position { position: f64, duration: f64, paused: bool },
    /// The audio and subtitle tracks, sent when mpv has read them and again
    /// whenever the chosen one changes.
    Tracks(Vec<Track>),
    /// This video is over (it ended, was stopped or replaced, failed, or mpv
    /// exited): its controls can go. `finished` is true when it played to the
    /// end of the file. mpv itself may stay open for the next video.
    Exited { finished: bool },
    /// The final position has been reported (or the report gave up): watch
    /// data can be reloaded.
    Stopped,
    /// mpv could not be started.
    Failed(String),
}

/// The preview frame for a moment in a video, cut from Jellyfin's preview
/// sheets and kept in `~/.cache/molcajete/trickplay`. Downloads the sheet the
/// first time; call it off the interface thread.
pub fn preview(session: &Session, id: &str, trickplay: &Trickplay, at: f64) -> Option<PathBuf> {
    let index = ((at / trickplay.interval) as u32).min(trickplay.count.saturating_sub(1));
    // Jellyfin's numbers, so never divide by a zero from it.
    let per_sheet = trickplay.columns.checked_mul(trickplay.rows).filter(|count| *count > 0)?;
    let sheet = index / per_sheet;
    let dir = PathBuf::from(std::env::var_os("HOME")?).join(format!(".cache/molcajete/trickplay/{id}-{}", trickplay.width));
    let frame = dir.join(format!("{index}.jpg"));
    if frame.exists() {
        return Some(frame);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let bytes = agent()
        .get(format!("{}/Videos/{id}/Trickplay/{}/{sheet}.jpg", server(), trickplay.width))
        .config()
        .timeout_global(Some(PICTURE))
        .build()
        .header("Authorization", authorization(Some(&session.token)))
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(20 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    let picture = image::load_from_memory(&bytes).ok()?;
    // Cut the whole sheet into frames at once; the next ones will be wanted soon.
    for slot in 0..per_sheet {
        let (x, y) = ((slot % trickplay.columns) * trickplay.tile_width, (slot / trickplay.columns) * trickplay.tile_height);
        if x + trickplay.tile_width > picture.width() || y + trickplay.tile_height > picture.height() {
            continue;
        }
        let tile = picture.crop_imm(x, y, trickplay.tile_width, trickplay.tile_height).to_rgb8();
        let _ = crate::library::save_jpeg(&tile, &dir.join(format!("{}.jpg", sheet * per_sheet + slot)));
    }
    frame.exists().then_some(frame)
}

/// Plays something in mpv, full screen, from where it was left, and reports
/// the position to Jellyfin until it ends. `on_event` hears the position
/// a few times a second, then `Exited` and `Stopped` (or `Failed`), each with
/// this playback's number, which is also returned; events from any other
/// playback should be ignored. An mpv already open plays it in the same
/// window.
pub fn play(session: Session, media: Media, on_event: impl Fn(u64, PlayerEvent) + Send + Sync + 'static) -> u64 {
    if crate::dry_launch() {
        eprintln!("molcajete: would play: {} ({})", media.title, media.id);
        let playback = NEXT_PLAYBACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        on_event(playback, PlayerEvent::Failed("Test copy: playback not started".into()));
        return playback;
    }
    let on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync> = std::sync::Arc::new(on_event);
    // One player at a time: claim the player now, so a second press cannot
    // start another.
    let playback = NEXT_PLAYBACK.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // An open mpv stays with the player while it is handed over, so nothing
    // closes it under the new video before that one is loaded.
    let previous = CURRENT_PLAYER.lock().ok().and_then(|mut current| {
        let open = current.as_ref().and_then(|(_, mpv)| mpv.clone());
        current.replace((playback, open))
    });
    // This playback's place in the report order is taken here, in the order
    // videos are chosen: its reports wait for the previous one's stop.
    let reports = reporter(playback, media.id.clone(), session.clone(), on_event.clone());
    std::thread::spawn(move || {
        // Off the interface thread: the file is looked for on disk, and
        // the saved tracks read the first time.
        let source = media
            .path
            .clone()
            .filter(|path| std::path::Path::new(path).exists())
            .unwrap_or_else(|| format!("{}/Videos/{}/stream?static=true&api_key={}", server(), media.id, session.token));
        let start = media.resume_ticks / 10_000_000;
        // The tracks last picked for this show, if any (choices.rs).
        let choice = media.series_id.as_deref().filter(|_| media.kind == "Episode").and_then(crate::choices::for_series);
        let picks = choice.as_ref().map(crate::choices::options).unwrap_or_default();
        let options = file_options(start, &media.title, &picks);
        let video = Video { playback, entry: None, start: start as f64, choice, reports, on_event: on_event.clone() };
        let video = match previous {
            // The mpv already open plays this one next, in the same window.
            Some((_, Some(mpv))) => match mpv.load(video, &source, &options) {
                Load::Sent => return,
                // Stopped, or another video chosen, meanwhile: that found
                // only this playback, without the mpv, which has to go now.
                Load::Superseded(video) => {
                    mpv.close_unless_kept();
                    return video.give_up();
                }
                // It is going (or not answering): start a new one.
                Load::Gone(video) => {
                    if let Ok(mut current) = CURRENT_PLAYER.lock()
                        && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
                    {
                        *current = Some((playback, None));
                    }
                    std::thread::spawn(move || end_player(&mpv));
                    video
                }
            },
            _ => video,
        };
        start_mpv(playback, video, source, options, on_event);
    });
    playback
}

/// Starts a new mpv for `video`, once no other exists: it opens idle, and
/// the video is loaded through its socket, like every one after it. A spare
/// mpv, open or on its way, is used instead of starting one.
pub(super) fn start_mpv(
    playback: u64,
    video: Video,
    source: String,
    options: String,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
) {
    let Some((video, source, options)) = hand_to_spare(video, source, options) else { return };
    // Wait until no mpv exists (the old one reaped; a stuck one is killed,
    // and given up on), then check this playback is still wanted.
    if !take_player_slot(|| owns(playback)) {
        if !owns(playback) {
            return video.give_up();
        }
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
        {
            *current = None;
        }
        return on_event(playback, PlayerEvent::Failed("The last video would not close".into()));
    }
    if !owns(playback) {
        free_player_slot();
        // Stopped, or another video chosen, before this one started.
        return video.give_up();
    }
    crate::timing::note(|| format!("play {playback}: starting mpv"));
    let socket = player_socket(&playback.to_string());
    let _ = std::fs::remove_file(&socket);
    let mut child = match spawn_mpv(&socket, false) {
        Ok(child) => child,
        Err(error) => {
            free_player_slot();
            if let Ok(mut current) = CURRENT_PLAYER.lock()
                && current.as_ref().is_some_and(|(owner, _)| *owner == playback)
            {
                *current = None;
            }
            return on_event(playback, PlayerEvent::Failed(format!("Could not start mpv: {error}")));
        }
    };
    let mpv = Mpv::new(child.id());
    let still_ours = CURRENT_PLAYER.lock().is_ok_and(|mut current| match current.as_mut() {
        Some((owner, slot)) if *owner == playback => {
            *slot = Some(mpv.clone());
            true
        }
        _ => false,
    });
    if !still_ours {
        // Given up while mpv was starting.
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&socket);
        free_player_slot();
        return video.give_up();
    }
    let (gone, on_exit) = reap(child, &mpv, &socket);
    let stream = connect(&mpv, &socket, &gone);
    run(&mpv, stream, Some((video, source, options)), &gone, on_exit);
}

/// mpv's options, with its control socket. A spare opens no window until a
/// video is loaded into it.
fn mpv_args(socket: &std::path::Path, spare: bool) -> Vec<String> {
    [
        // Open before the first file and after the last, so the next
        // episode can be loaded into the same window.
        "--idle=yes",
        // Each video starts playing, with its own tracks (or the ones
        // picked for its show), as in a fresh mpv.
        "--reset-on-next-file=pause,aid,sid",
        "--fs",
        if spare { "--force-window=no" } else { "--force-window=immediate" },
        "--profile=high-quality",
        "--hwdec=auto-safe",
        // A queue of its own for compute makes the NVIDIA driver take
        // about 150 ms longer (400 ms under load) to open the GPU, and
        // playback here gains nothing from it.
        "--vulkan-async-compute=no",
        // molcajete draws its own controls over the picture.
        "--osd-level=0",
        "--osd-on-seek=no",
    ]
    .into_iter()
    .map(String::from)
    .chain([format!("--input-ipc-server={}", socket.display())])
    .collect()
}

/// Starts mpv. A spare dies with the thread that started it (which follows
/// it until it exits), so it never outlives the home screen unseen.
fn spawn_mpv(socket: &std::path::Path, spare: bool) -> std::io::Result<std::process::Child> {
    let mut command = Command::new("mpv");
    command.args(mpv_args(socket, spare));
    if spare {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe and touches nothing shared.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
    command.spawn()
}

/// Reaps mpv on its own thread, so a slow Jellyfin report can never keep
/// the next player waiting. Returns the flag it raises when mpv has
/// exited, and the channel it says so on once it has tidied up.
fn reap(
    mut child: std::process::Child,
    mpv: &std::sync::Arc<Mpv>,
    socket: &std::path::Path,
) -> (std::sync::Arc<std::sync::atomic::AtomicBool>, mpsc::Receiver<()>) {
    slot_holder(mpv.pid);
    let (exited, on_exit) = mpsc::channel::<()>();
    let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (flag, socket, mpv) = (gone.clone(), socket.to_path_buf(), mpv.clone());
    std::thread::spawn(move || {
        let _ = child.wait();
        // Said first, so a reader still waiting for the socket gives up.
        flag.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && let Some((owner, open)) = current.as_mut()
            && open.as_ref().is_some_and(|open| std::sync::Arc::ptr_eq(open, &mpv))
        {
            // A video handed this mpv but not loaded into it yet is still
            // wanted: it starts a new one.
            if *owner > mpv.last_load.load(std::sync::atomic::Ordering::Relaxed) {
                *open = None;
            } else {
                *current = None;
            }
        }
        // A spare that died before it was used is no longer one.
        drop_spare(&mpv);
        let _ = std::fs::remove_file(&socket);
        free_player_slot();
        let _ = exited.send(());
        // The player is free again after a video: the next one gets a spare.
        // Not after a spare nobody used, which would only fail again.
        if mpv.last_load.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            start_spare();
        }
    });
    (gone, on_exit)
}

/// Waits for mpv's control socket, giving up if it has exited, and asks it
/// for what the controls follow. Tried at once: a quick mpv is not kept
/// waiting for a first sleep. Returns the half the reader reads.
fn connect(mpv: &Mpv, socket: &std::path::Path, gone: &std::sync::atomic::AtomicBool) -> Option<UnixStream> {
    let asked = Instant::now();
    let stream = loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            break stream;
        }
        if gone.load(std::sync::atomic::Ordering::Relaxed) || asked.elapsed() >= SOCKET_WAIT {
            return None;
        }
        std::thread::sleep(EXIT_POLL);
    };
    let mut out = stream.try_clone().ok()?;
    let _ = out.write_all(
        b"{\"command\":[\"observe_property\",1,\"time-pos\"]}\n{\"command\":[\"observe_property\",2,\"pause\"]}\n{\"command\":[\"observe_property\",3,\"duration\"]}\n\
          {\"command\":[\"observe_property\",4,\"track-list\"]}\n",
    );
    // An mpv that stops reading must not hold up whoever writes to it.
    let _ = out.set_write_timeout(Some(WRITE_WAIT));
    *mpv.writer.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(out);
    Some(stream)
}

/// Loads `first` into mpv (none: a spare nobody used, which is closed) and
/// follows it, and every video after it, until mpv has gone.
fn run(
    mpv: &std::sync::Arc<Mpv>,
    stream: Option<UnixStream>,
    first: Option<(Video, String, String)>,
    gone: &std::sync::atomic::AtomicBool,
    on_exit: mpsc::Receiver<()>,
) {
    let mut playing = None;
    let failed = match (stream, first) {
        (Some(stream), Some((video, source, options))) => match mpv.load(video, &source, &options) {
            Load::Sent => {
                playing = watch(mpv, stream);
                None
            }
            Load::Gone(video) => Some(video),
            Load::Superseded(video) => {
                video.give_up();
                // A newer video may have been handed this mpv.
                if mpv.close_unless_kept() {
                    playing = watch(mpv, stream);
                }
                None
            }
        },
        (None, Some((video, _, _))) => Some(video),
        (_, None) => None,
    };
    // The socket closed with mpv still there (it gave up on its control
    // connection), it never answered, or it was a spare nobody used: it
    // goes, so its videos can end.
    if !gone.load(std::sync::atomic::Ordering::Relaxed) {
        if failed.is_some() || playing.is_some() || mpv.last_load.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            kill_mpv(mpv.pid);
        } else {
            end_player(mpv);
        }
    }
    let _ = on_exit.recv();
    // mpv has gone: what it was playing, and anything sent to it since, is over.
    let left = {
        let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.gone = true;
        std::mem::take(&mut queue.waiting)
    };
    if let Some(now) = playing {
        now.finish(false);
    }
    left.into_iter().for_each(Video::give_up);
    if let Some(video) = failed {
        // The reaper keeps a claim on an mpv nothing was loaded into; give it up.
        if let Ok(mut current) = CURRENT_PLAYER.lock()
            && current.as_ref().is_some_and(|(owner, _)| *owner == video.playback)
        {
            *current = None;
        }
        (video.on_event)(video.playback, PlayerEvent::Failed("The player did not start".into()));
    }
}

// ------------------------------------------------------------ spare mpv --

/// A spare mpv, kept open while the home screen waits so a video chosen
/// there skips starting a process (100 to 700 ms, more under load). It is
/// idle with no window and no sound until a video is handed to it: mpv
/// opens both, and the GPU, only for a file. At most one, and only while
/// no video wants the player (it holds the player slot like any mpv).
enum Spare {
    None,
    /// On its way: a video chosen now waits for it rather than start a
    /// second mpv that would wait for its slot.
    Starting,
    /// Open; the video handed to it goes down `hand`.
    Ready { mpv: std::sync::Arc<Mpv>, hand: mpsc::Sender<(Video, String, String)> },
}

static SPARE: (Mutex<Spare>, std::sync::Condvar) = (Mutex::new(Spare::None), std::sync::Condvar::new());
/// Set once the home screen has a Jellyfin session: only then is a spare kept.
static SPARE_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Numbers the spares' sockets.
static SPARES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Keeps a spare mpv open from now on, for the videos chosen on the home
/// screen. Not in a test copy, which plays nothing.
pub fn keep_spare_player() {
    if crate::dry_launch() || SPARE_WANTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    start_spare();
}

/// Starts a spare, unless one is open or on its way, or a video wants the
/// player. Its thread then follows it until it exits, which a spare must
/// (see `spawn_mpv`).
fn start_spare() {
    if !SPARE_WANTED.load(std::sync::atomic::Ordering::Relaxed) {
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

fn set_spare(to: Spare) {
    let (spare, changed) = &SPARE;
    *spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = to;
    changed.notify_all();
}

/// Forgets `mpv` as the spare, if it is it, so nothing is handed to it.
fn drop_spare(mpv: &std::sync::Arc<Mpv>) {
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
fn run_spare() {
    if !take_free_slot() {
        return set_spare(Spare::None);
    }
    let socket = player_socket(&format!("spare-{}", SPARES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_file(&socket);
    let child = match spawn_mpv(&socket, true) {
        Ok(child) => child,
        Err(error) => {
            eprintln!("molcajete: could not start a spare mpv: {error}");
            free_player_slot();
            return set_spare(Spare::None);
        }
    };
    let mpv = Mpv::new(child.id());
    let (gone, on_exit) = reap(child, &mpv, &socket);
    let stream = connect(&mpv, &socket, &gone);
    // Offered only once it answers: a video chosen meanwhile waits for it,
    // and one chosen if it never does starts an mpv of its own.
    let first = if stream.is_some() {
        let (hand, handed) = mpsc::channel();
        // Not if it has already exited: its reaper, which says so first,
        // has looked for it as the spare and found nothing to drop.
        let (spare, changed) = &SPARE;
        let mut held = spare.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *held = if gone.load(std::sync::atomic::Ordering::Relaxed) { Spare::None } else { Spare::Ready { mpv: mpv.clone(), hand } };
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
    if used && stream.is_some() {
        // From now on it keeps its window between videos, as when the
        // next episode is on its way.
        mpv.send(&json!(["set_property", "force-window", "yes"]));
    }
    run(&mpv, stream, first, &gone, on_exit);
    // A spare that was used, even if stopped before its video loaded, gets
    // a successor (the reaper only sees videos that loaded).
    if used {
        start_spare();
    }
}

/// Hands `video` to the spare mpv, waiting for one on its way. Gives it
/// back when there is no spare, to start an mpv for it.
fn hand_to_spare(video: Video, source: String, options: String) -> Option<(Video, String, String)> {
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

/// The video mpv is playing, as the reader follows it.
pub(super) struct Now {
    video: Video,
    position: f64,
    paused: bool,
    duration: f64,
    /// mpv has a position: the file is really playing.
    playing: bool,
    /// When the controls and Jellyfin were last told.
    told: Instant,
    reported: Instant,
    tracks: Vec<Track>,
    /// The saved tracks have been picked (choices.rs), or there are none.
    picked: bool,
}

impl Now {
    fn new(video: Video) -> Now {
        let _ = video.reports.send((PLAYING, video.start, false));
        let picked = video.choice.is_none();
        Now {
            position: video.start,
            video,
            paused: false,
            duration: 0.,
            playing: false,
            told: Instant::now(),
            reported: Instant::now(),
            tracks: Vec::new(),
            picked,
        }
    }

    /// The video is over: Jellyfin hears where it stopped, and the controls
    /// that it has.
    fn finish(self, finished: bool) {
        let _ = self.video.reports.send((STOPPED, self.position, self.paused));
        (self.video.on_event)(self.video.playback, PlayerEvent::Exited { finished });
    }
}

/// Follows mpv until it closes its socket: each video from its `start-file`
/// to its `end-file`. Returns the one still playing when mpv went, if any.
pub(super) fn watch(mpv: &std::sync::Arc<Mpv>, stream: UnixStream) -> Option<Now> {
    let mut now: Option<Now> = None;
    // mpv can pass on a title that is not valid UTF-8: read bytes, so one
    // odd file cannot end the reader.
    for line in BufReader::new(stream).split(b'\n').map_while(|line| line.ok()) {
        let Ok(event) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&line)) else { continue };
        // mpv's answer to a load: the playlist entry the video will start
        // as, or an error, and then the video will never start.
        if let Some(playback) = event["request_id"].as_u64().filter(|id| *id > 0) {
            let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(at) = queue.waiting.iter().position(|video| video.playback == playback) {
                if event["error"] == "success" {
                    queue.waiting[at].entry = event["data"]["playlist_entry_id"].as_i64();
                } else if let Some(video) = queue.waiting.remove(at) {
                    eprintln!("molcajete: mpv would not open the video: {}", event["error"]);
                    if now.is_none() && queue.waiting.is_empty() {
                        mpv.close_when_idle(&queue);
                    }
                    drop(queue);
                    video.give_up();
                }
            }
            continue;
        }
        match event["event"].as_str() {
            Some("start-file") => {
                if let Some(old) = now.take() {
                    old.finish(false);
                }
                // Loads replaced before they started never get a start-file
                // of their own: they are over.
                let entry = event["playlist_entry_id"].as_i64();
                let (skipped, started) = {
                    let mut queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    let mut skipped = Vec::new();
                    while queue.waiting.front().is_some_and(|video| video.entry.is_some() && video.entry < entry) {
                        skipped.extend(queue.waiting.pop_front());
                    }
                    (skipped, queue.waiting.pop_front())
                };
                skipped.into_iter().for_each(Video::give_up);
                now = started.map(Now::new);
            }
            Some("end-file") => {
                if let Some(old) = now.take() {
                    old.finish(event["reason"] == "eof");
                }
                // Nothing more to play: closed unless something comes soon.
                let queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if queue.waiting.is_empty() {
                    mpv.close_when_idle(&queue);
                }
            }
            Some("property-change") => {
                let Some(now) = now.as_mut() else { continue };
                // mpv answers each observation at once, before the file has
                // opened. The first position goes out only once it has a
                // real one, which is how the controls know it is playing.
                match event["id"].as_u64() {
                    Some(1) => {
                        if let Some(at) = event["data"].as_f64() {
                            now.position = at;
                            if !now.playing {
                                now.playing = true;
                                crate::timing::note(|| format!("play {}: playing", now.video.playback));
                                now.told = Instant::now() - Duration::from_secs(1);
                            }
                        }
                    }
                    Some(2) => {
                        now.paused = event["data"].as_bool().unwrap_or(now.paused);
                        now.told = Instant::now() - Duration::from_secs(1);
                    }
                    Some(3) => now.duration = event["data"].as_f64().unwrap_or(now.duration),
                    Some(4) => {
                        // Empty once the file is closed; nothing to show then.
                        let tracks = tracks(&event["data"]);
                        if !tracks.is_empty() {
                            now.tracks = tracks.clone();
                            (now.video.on_event)(now.video.playback, PlayerEvent::Tracks(tracks));
                        }
                    }
                    _ => {}
                }
                // The saved tracks are picked once the file is playing and
                // its tracks are known.
                if now.playing && !now.picked && !now.tracks.is_empty() {
                    now.picked = true;
                    // Not once the next video has been sent: these tracks
                    // are this file's.
                    // Held while writing, so no load goes out in between.
                    let queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(choice) = now.video.choice.as_ref().filter(|_| queue.waiting.is_empty()) {
                        for command in crate::choices::commands(choice, &now.tracks) {
                            mpv.send(&command);
                        }
                    }
                }
                if now.playing && event["id"].as_u64() != Some(4) && now.told.elapsed() >= Duration::from_millis(250) {
                    (now.video.on_event)(
                        now.video.playback,
                        PlayerEvent::Position { position: now.position, duration: now.duration, paused: now.paused },
                    );
                    now.told = Instant::now();
                }
            }
            _ => {}
        }
        if let Some(now) = now.as_mut()
            && now.reported.elapsed() >= Duration::from_secs(10)
        {
            let _ = now.video.reports.send((PROGRESS, now.position, now.paused));
            now.reported = Instant::now();
        }
    }
    now
}

/// An audio or subtitle track of the playing file, from mpv's `track-list`.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// mpv's track number, what `aid` and `sid` are set to.
    pub id: i64,
    pub audio: bool,
    pub title: Option<String>,
    /// The language code, such as `eng` or `jpn`.
    pub lang: Option<String>,
    pub channels: Option<u64>,
    pub forced: bool,
    pub selected: bool,
}

pub(super) fn tracks(list: &Value) -> Vec<Track> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|track| {
            let audio = match track["type"].as_str()? {
                "audio" => true,
                "sub" => false,
                _ => return None,
            };
            let text = |key: &str| track[key].as_str().map(str::trim).filter(|text| !text.is_empty()).map(String::from);
            Some(Track {
                id: track["id"].as_i64()?,
                audio,
                title: text("title"),
                lang: text("lang"),
                channels: track["demux-channel-count"].as_u64(),
                forced: track["forced"].as_bool().unwrap_or(false),
                selected: track["selected"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Sends a command to the playing mpv, if there is one.
pub fn player_command(command: Value) {
    if let Some(mpv) = CURRENT_PLAYER.lock().ok().and_then(|current| current.as_ref().and_then(|(_, mpv)| mpv.clone())) {
        mpv.send(&command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_copy_never_starts_mpv() {
        // Nothing else in the tests reads these. A server nobody answers on,
        // in case the switch were ever ignored.
        unsafe {
            std::env::set_var("MOLCAJETE_DRY_LAUNCH", "1");
            std::env::set_var("MOLCAJETE_JELLYFIN", "http://127.0.0.1:9");
        }
        assert!(crate::dry_launch(), "refusing to try playback without the dry switch");
        let media = Media {
            id: "test".into(),
            kind: "Movie".into(),
            series_id: None,
            season_id: None,
            title: "Test".into(),
            line: String::new(),
            tile: None,
            hero: None,
            path: Some("/nonexistent".into()),
            resume_ticks: 0,
            progress: None,
            chapters: Vec::new(),
            trickplay: None,
            art: Art::default(),
        };
        let session = Session { token: "none".into(), user_id: "none".into() };
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let heard = events.clone();
        let playback = play(session, media, move |playback, event| heard.lock().unwrap().push((playback, event)));
        // Refused at once, on this thread, and no player was claimed.
        let events = events.lock().unwrap();
        assert!(matches!(events.as_slice(), [(number, PlayerEvent::Failed(_))] if *number == playback));
        assert!(CURRENT_PLAYER.lock().unwrap().is_none());
    }

    #[test]
    fn an_ended_process_is_seen_at_once_and_a_stuck_one_is_given_up_on() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let reaper = std::thread::spawn(move || child.wait());
        let start = Instant::now();
        assert!(!gone_within(pid, Duration::from_millis(200)));
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(200) && waited < Duration::from_millis(600), "{waited:?}");
        // Not an mpv: left alone.
        kill_mpv(pid);
        assert!(!gone_within(pid, Duration::from_millis(100)));
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        let start = Instant::now();
        assert!(gone_within(pid, Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_millis(500), "seen within a poll or two: {:?}", start.elapsed());
        let _ = reaper.join();
    }

    #[test]
    fn a_new_player_waits_for_the_old_one_but_not_for_ever() {
        // Nothing else in the tests takes the slot.
        assert!(take_slot_within(Duration::ZERO, Duration::ZERO, || true), "free: taken at once");
        let start = Instant::now();
        assert!(!take_slot_within(Duration::from_millis(100), Duration::from_millis(50), || true), "still busy: given up on");
        // A video no longer wanted gives up without killing what holds it.
        let start = Instant::now();
        assert!(!take_slot_within(Duration::from_millis(50), Duration::from_secs(5), || false));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(start.elapsed() < Duration::from_millis(500));
        // Freed while waiting: taken as soon as it is.
        let freer = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            free_player_slot();
        });
        let start = Instant::now();
        assert!(take_slot_within(Duration::from_secs(5), Duration::ZERO, || true));
        assert!(start.elapsed() < Duration::from_secs(2));
        freer.join().unwrap();
        // A spare only takes it when it is free.
        assert!(!take_free_slot(), "busy: a spare gets out of the way");
        free_player_slot();
        assert!(take_free_slot());
        assert!(!take_free_slot(), "one at a time");
        free_player_slot();
        assert_eq!(*PLAYER_BUSY.0.lock().unwrap(), Slot::default());
    }

    #[test]
    fn a_spare_mpv_opens_no_window_until_it_plays() {
        let socket = std::path::Path::new("/run/test/molcajete-mpv-spare-0.sock");
        let spare = mpv_args(socket, true);
        let fresh = mpv_args(socket, false);
        assert!(spare.contains(&"--force-window=no".into()));
        assert!(fresh.contains(&"--force-window=immediate".into()));
        for args in [&spare, &fresh] {
            // Idle between videos, so the next episode goes into the same window.
            assert!(args.contains(&"--idle=yes".into()));
            assert!(args.contains(&"--vulkan-async-compute=no".into()));
            assert_eq!(args.last().unwrap(), "--input-ipc-server=/run/test/molcajete-mpv-spare-0.sock");
        }
    }

    #[test]
    fn reports_that_piled_up_send_only_what_is_still_news() {
        let progress = |at: f64| (PROGRESS, at, false);
        assert_eq!(still_news(vec![progress(10.), progress(20.), progress(30.)]), [progress(30.)]);
        assert_eq!(still_news(vec![(PLAYING, 0., false), progress(10.), (STOPPED, 15., true)]), [(PLAYING, 0., false), (STOPPED, 15., true)]);
        assert_eq!(still_news(vec![(PLAYING, 0., false)]), [(PLAYING, 0., false)]);
        assert!(still_news(Vec::new()).is_empty());
    }

    #[test]
    fn file_options_survive_commas_and_brackets() {
        assert_eq!(
            file_options(95, "Me, Myself [and I]", &[("alang", "eng,en".into()), ("sid", "no".into())]),
            "start=%2%95,force-media-title=%18%Me, Myself [and I],alang=%6%eng,en,sid=%2%no"
        );
        // Lengths are in bytes, as mpv counts them.
        assert_eq!(file_options(0, "Café", &[]), "start=%1%0,force-media-title=%5%Café");
    }

    #[test]
    fn reads_mpv_track_list() {
        // As mpv 0.40 sends it for a file with one video, two audio and two
        // subtitle tracks.
        let list: Value = serde_json::from_str(
            r#"[{"id":1,"type":"video","selected":true,"codec":"h264"},
                {"id":1,"type":"audio","title":"Stereo","lang":"eng","selected":true,"default":true,"forced":false,"demux-channel-count":2},
                {"id":2,"type":"audio","lang":"jpn","selected":false,"forced":false,"demux-channel-count":6},
                {"id":1,"type":"sub","lang":"eng","selected":false,"forced":true},
                {"id":2,"type":"sub","title":"Latin America","lang":"spa","selected":true,"forced":false}]"#,
        )
        .unwrap();
        let tracks = tracks(&list);
        assert_eq!(tracks.len(), 4);
        assert_eq!(
            tracks[0],
            Track { id: 1, audio: true, title: Some("Stereo".into()), lang: Some("eng".into()), channels: Some(2), forced: false, selected: true }
        );
        assert_eq!(tracks[1].channels, Some(6));
        assert!(!tracks[2].audio && tracks[2].forced && !tracks[2].selected);
        assert_eq!((tracks[3].id, tracks[3].selected), (2, true));
        assert!(super::tracks(&Value::Null).is_empty());
    }
}
