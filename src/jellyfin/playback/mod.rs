//! Playing in mpv: one player at a time, its controls over a socket, the
//! next episode queued in the same window, and progress reported back to
//! Jellyfin.

use super::*;

mod keys;
mod reader;
mod reports;
mod slot;
mod spare;

pub use keys::VideoKey;
pub use reader::Track;
use reader::*;
use reports::*;
use slot::*;
pub use spare::*;

/// The mpv window's app id, so the home screen can tell when it is in front.
pub const PLAYER_APP_ID: &str = "mpv";

/// The playback that owns the player (a number from `NEXT_PLAYBACK`) and its
/// mpv once there is one, so there is only ever one: a new video is loaded
/// into the mpv already open (or the old player is closed first, if it is
/// going), and stopping works even if its socket is gone.
pub(super) static CURRENT_PLAYER: std::sync::Mutex<Option<(u64, Option<std::sync::Arc<Mpv>>)>> = std::sync::Mutex::new(None);
pub(super) static NEXT_PLAYBACK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long an old player gets to quit when asked before it is killed.
pub(super) const QUIT_GRACE: Duration = Duration::from_millis(500);
/// How often a player being ended is looked for in `/proc`.
pub(super) const EXIT_POLL: Duration = Duration::from_millis(50);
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
pub fn owns(playback: u64) -> bool {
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
    /// Its chapters, for where its credits start.
    chapters: Vec<(f64, String)>,
    choice: Option<crate::choices::Choice>,
    reports: std::sync::mpsc::Sender<Report>,
    on_event: std::sync::Arc<dyn Fn(u64, PlayerEvent) + Send + Sync>,
}

impl Video {
    /// It never started (given up on before mpv opened it, or mpv went):
    /// its controls can go, and there is nothing to tell Jellyfin.
    fn give_up(self) {
        (self.on_event)(self.playback, PlayerEvent::Exited { ended: Ended::Stopped });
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
        // How videos are watched, whatever it was when this mpv started.
        for command in crate::player::comfort::commands() {
            self.send(&command);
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
///
/// A resume starts at the keyframe at or before the saved position
/// (`hr-seek=no`): a precise start decodes everything from that keyframe on
/// first, about 350 ms for an AV1 episode on the TV against 35 ms, and the
/// few seconds it goes back are seconds already seen. The player's own seeks
/// say `exact`, so they stay precise. (Setting `hr-seek` back once the first
/// frame is in could land on the next file instead, after a quick switch.)
pub(super) fn file_options(start: u64, title: &str, picks: &[(&str, String)]) -> String {
    let quote = |value: &str| format!("%{}%{value}", value.len());
    let mut options = vec![format!("start={}", quote(&start.to_string()))];
    if start > 0 {
        options.push(format!("hr-seek={}", quote("no")));
    }
    options.push(format!("force-media-title={}", quote(title)));
    options.extend(picks.iter().map(|(option, value)| format!("{option}={}", quote(value))));
    options.join(",")
}

/// How a video came to be over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Played to the end of the file.
    Finished,
    /// Stopped, replaced, or mpv went: nothing to say about it.
    Stopped,
    /// It stopped coming partway through, as when the network drops,
    /// Jellyfin goes away or the file is cut short. mpv calls that the end
    /// of the file too.
    Cut,
    /// It never started playing: what Jellyfin sent could not be opened.
    NotOpened,
}

/// What the player overlay needs to know, sent as it changes.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    /// Where the video is. The first one comes once mpv is really playing
    /// (it has a position), so it also says the video has started.
    Position { position: f64, duration: f64, paused: bool },
    /// mpv has begun to open the video. From a slow stream it can be a
    /// while before the first position.
    Opening,
    /// The picture stands still: a stream has run dry, or a seek is not there
    /// yet. False once it plays on.
    Stalled(bool),
    /// The audio and subtitle tracks, sent when mpv has read them and again
    /// whenever the chosen one changes.
    Tracks(Vec<Track>),
    /// This video is over (it ended, was stopped or replaced, failed, or mpv
    /// exited): its controls can go, and `ended` says how. mpv itself may
    /// stay open for the next video.
    Exited { ended: Ended },
    /// The final position has been reported (or the report gave up): watch
    /// data can be reloaded.
    Stopped,
    /// mpv could not be started.
    Failed(String),
    /// Handed to the spare mpv, whose window waits minimized: it has to be
    /// brought forward. Sent before the video's first position.
    Minimized,
    /// The picture was clicked with the mouse. (While it has the whole
    /// screen the controls over it take the clicks.)
    Clicked,
    /// A key of a keyboard's, and whether it is only still held down.
    Key(VideoKey, bool),
}

/// The preview frame for a moment in a video, cut from Jellyfin's preview
/// sheets and kept in `~/.cache/molcajete/trickplay`. Downloads the sheet the
/// first time; call it off the interface thread.
pub fn preview(session: &Session, id: &str, trickplay: &Trickplay, at: f64) -> Option<PathBuf> {
    if !super::safe_id(id) {
        return None;
    }
    // No frames, or no spacing between them: nothing to show.
    if trickplay.count == 0 || trickplay.interval.is_nan() || trickplay.interval <= 0. {
        return None;
    }
    let index = ((at / trickplay.interval) as u32).min(trickplay.count - 1);
    let per_sheet = per_sheet(trickplay)?;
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
    for (slot, x, y) in frames_on_sheet(trickplay, per_sheet, picture.width(), picture.height()) {
        // Past the last frame there is no frame to keep, whatever the sheet
        // holds (and no number that wraps round onto an early one).
        let Some(index) = (sheet * per_sheet).checked_add(slot).filter(|index| *index < trickplay.count) else { continue };
        let tile = picture.crop_imm(x, y, trickplay.tile_width, trickplay.tile_height).to_rgb8();
        let _ = crate::library::save_jpeg(&tile, &dir.join(format!("{index}.jpg")));
    }
    frame.exists().then_some(frame)
}

/// The most frames one preview sheet is taken to hold. Jellyfin makes them
/// 10 by 10.
const MOST_PER_SHEET: u32 = 1024;

/// How many frames a preview sheet holds, by Jellyfin's numbers: none if
/// they say zero, or so many that cutting them up would spin for minutes.
fn per_sheet(trickplay: &Trickplay) -> Option<u32> {
    trickplay.columns.checked_mul(trickplay.rows).filter(|count| (1..=MOST_PER_SHEET).contains(count))
}

/// Where each frame of a sheet `width` by `height` is, as (slot, x, y):
/// only those wholly on the picture, by arithmetic that cannot overflow
/// whatever Jellyfin says.
fn frames_on_sheet(trickplay: &Trickplay, per_sheet: u32, width: u32, height: u32) -> Vec<(u32, u32, u32)> {
    let (w, h) = (trickplay.tile_width, trickplay.tile_height);
    if w == 0 || h == 0 || trickplay.columns == 0 {
        return Vec::new();
    }
    (0..per_sheet)
        .filter_map(|slot| {
            let x = (slot % trickplay.columns).checked_mul(w)?;
            let y = (slot / trickplay.columns).checked_mul(h)?;
            (x.checked_add(w)? <= width && y.checked_add(h)? <= height).then_some((slot, x, y))
        })
        .collect()
}

/// How mpv plays a stream: read well ahead, so a line that drops for a
/// minute is not seen. It does so by itself for an address, not for a file
/// on a network mount, which it takes for one on the disk and reads a second
/// ahead of. (256 MiB is about four minutes of a 1080p episode; mpv's own
/// limit is 150.)
const READ_AHEAD: [(&str, &str); 2] = [("cache", "yes"), ("demuxer-max-bytes", "256MiB")];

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
        // A video read from a network mount is a stream: downloads make way.
        let streamed = crate::requests::giving_way::playing(playback, &source) || source.starts_with("http");
        let start = media.resume_ticks / 10_000_000;
        // The tracks last picked for this show or movie, if any
        // (choices.rs). With no sound picked, English rather than a dub
        // made for another country.
        let mut choice = crate::choices::made_for(&media);
        if choice.as_ref().is_none_or(|choice| choice.audio.is_none())
            && let Some(english) = super::dubs::english_instead(&session, &media)
        {
            let subtitles = choice.and_then(|choice| choice.subtitles).or(english.subtitles);
            choice = Some(crate::choices::Choice { audio: english.audio, subtitles });
        }
        let mut picks = choice.as_ref().map(crate::choices::options).unwrap_or_default();
        if streamed {
            picks.extend(READ_AHEAD.map(|(option, value)| (option, value.to_string())));
        }
        let options = file_options(start, &media.title, &picks);
        let video = Video { playback, entry: None, start: start as f64, chapters: media.chapters.clone(), choice, reports, on_event: on_event.clone() };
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

/// mpv's options, with its control socket. A spare opens its window
/// minimized, ahead of the video it waits for.
fn mpv_args(socket: &std::path::Path, spare: bool) -> Vec<String> {
    let mut args: Vec<String> = [
        // Open before the first file and after the last, so the next
        // episode can be loaded into the same window.
        "--idle=yes",
        // Each video starts playing, with its own tracks (or the ones
        // picked for its show), as in a fresh mpv.
        "--reset-on-next-file=pause,aid,sid,sub-delay",
        "--fs",
        // No title bar when it is not full screen, in the corner
        // (home/small_video.rs).
        "--border=no",
        "--force-window=immediate",
        "--profile=high-quality",
        "--hwdec=auto-safe",
        // OpenGL, not Vulkan: creating a Vulkan device takes the NVIDIA
        // driver about 400 ms; an EGL context about 80. On guac's TV, with
        // a spare that opened the GPU only when handed a video, one played
        // 351-362 ms after A instead of 656-800, decoded by NVDEC either
        // way. guac's labwc composites in 8 bits and has no colour
        // management, so Vulkan's 10-bit surface and HDR paths gave nothing
        // on screen there.
        "--gpu-api=opengl",
        // molcajete draws its own controls over the picture.
        "--osd-level=0",
        "--osd-on-seek=no",
        // No status line ("AV: 00:06:12 / 00:11:48") on its output, which is
        // the TV session's log: it was over half of it. Warnings and errors
        // still go there.
        "--quiet",
        // Its own extras that nothing here opens: web pages (which it also
        // tries, with the video's address in the log, when a file will not
        // play), its statistics, console and menus. Each is a script with a
        // thread of its own; without them it starts a little sooner. Its
        // bar under the mouse stays (Select + B).
        "--ytdl=no",
        "--load-stats-overlay=no",
        "--load-console=no",
        "--load-commands=no",
        "--load-select=no",
        "--load-positioning=no",
        "--load-context-menu=no",
        "--load-auto-profiles=no",
        // Nor its keys: it passes on the few the home screen has (keys.rs).
        "--input-default-bindings=no",
        // Nor its logo and "Drop files or URLs to play here" while it has
        // nothing open yet.
        "--script-opts-append=osc-idlescreen=no",
        // Its bar comes when the mouse moves, not whenever its window opens
        // under a mouse left lying: it showed for a moment as each video
        // started, under ours.
        "--script-opts-append=osc-minmousemove=2",
        // Small in the corner it stays where it was put: dragged from there
        // it could not be made whole again.
        "--window-dragging=no",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    if spare {
        // The window, the GPU and the decoder's link to it are what take
        // a video long to start (on guac's TV, 340-460 ms from loading a
        // file to its first frame; 40-70 with them ready). A spare readies
        // them while it waits, its window minimized out of sight; the home
        // screen brings it forward when the video first reports.
        args.push("--window-minimized=yes".into());
        // NVIDIA's decoder hands frames to OpenGL through CUDA: loaded with
        // the window rather than on the first file. (mpv calls this option
        // a debugging one; a fresh mpv keeps choosing for itself.)
        if std::path::Path::new("/proc/driver/nvidia").exists() {
            args.push("--gpu-hwdec-interop=cuda".into());
        }
    }
    args.push(format!("--input-ipc-server={}", socket.display()));
    args
}

/// Starts mpv. It dies with the thread that started it, which follows it
/// until it exits, so it never outlives the home screen: an mpv left behind
/// by a home screen that crashed played on, then sat black in front of the
/// next one, with nothing to stop it. Killed outright, since an mpv stuck
/// on its display may never act on a request to quit.
fn spawn_mpv(socket: &std::path::Path, spare: bool) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("mpv");
    command.args(mpv_args(socket, spare));
    // SAFETY: prctl is async-signal-safe and touches nothing shared.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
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
/// for what the controls follow, and to say when it is clicked or a key is
/// pressed. Tried at once: a quick mpv is not kept waiting for a first
/// sleep. Returns the half the reader reads.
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
          {\"command\":[\"observe_property\",4,\"track-list\"]}\n{\"command\":[\"observe_property\",5,\"paused-for-cache\"]}\n{\"command\":[\"observe_property\",6,\"seeking\"]}\n\
          {\"command\":[\"keybind\",\"MBTN_LEFT\",\"script-message clicked\"]}\n{\"command\":[\"keybind\",\"CLOSE_WIN\",\"quit\"]}\n",
    );
    let _ = out.write_all(keys::binds().as_bytes());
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
        now.finish(Ended::Stopped);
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
            still_tag: None,
            logo: None,
            path: Some("/nonexistent".into()),
            resume_ticks: 0,
            progress: None,
            seen: Seen::No,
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
        assert!(start.elapsed() < Duration::from_millis(500));
        // A video no longer wanted gives up without killing what holds it.
        let start = Instant::now();
        assert!(!take_slot_within(Duration::from_millis(50), Duration::from_secs(5), || false));
        assert!(start.elapsed() < Duration::from_secs(1));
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

    /// What the controls hear while `watch` reads `events` from mpv, with
    /// `videos` loaded (each a playback number and the playlist entry mpv
    /// gave it, if any).
    fn heard(videos: &[(u64, Option<i64>)], events: &[Value]) -> Vec<String> {
        use std::io::Write as _;
        let mpv = Mpv::new(0);
        let heard = std::sync::Arc::new(Mutex::new(Vec::new()));
        let (reports, _kept) = std::sync::mpsc::channel();
        {
            let mut queue = mpv.queue.lock().unwrap();
            for &(playback, entry) in videos {
                let heard = heard.clone();
                queue.waiting.push_back(Video {
                    playback,
                    entry,
                    start: 0.,
                    chapters: Vec::new(),
                    choice: None,
                    reports: reports.clone(),
                    on_event: std::sync::Arc::new(move |playback, event| {
                        let said = match event {
                            PlayerEvent::Position { position, .. } => format!("{playback} at {position}"),
                            PlayerEvent::Exited { ended } => format!("{playback} over, {ended:?}"),
                            other => format!("{playback} {other:?}"),
                        };
                        heard.lock().unwrap().push(said);
                    }),
                });
            }
        }
        let (mut mpv_side, ours) = UnixStream::pair().unwrap();
        for event in events {
            writeln!(mpv_side, "{event}").unwrap();
        }
        drop(mpv_side);
        drop(watch(&mpv, ours));
        heard.lock().unwrap().clone()
    }

    /// What Jellyfin hears, and what is sent to mpv, for one video resumed
    /// at `start` as mpv tells `events`.
    fn resumed(start: f64, events: &[Value]) -> (Vec<Report>, String) {
        resumed_as(start, Vec::new(), events)
    }

    fn resumed_as(start: f64, chapters: Vec<(f64, String)>, events: &[Value]) -> (Vec<Report>, String) {
        use std::io::{Read as _, Write as _};
        let mpv = Mpv::new(0);
        let (reports, heard) = std::sync::mpsc::channel();
        mpv.queue.lock().unwrap().waiting.push_back(Video {
            playback: 1,
            entry: Some(1),
            start,
            chapters,
            choice: None,
            reports,
            on_event: std::sync::Arc::new(|_, _| {}),
        });
        let (sent, mut to_mpv) = UnixStream::pair().unwrap();
        *mpv.writer.lock().unwrap() = Some(sent);
        let (mut mpv_side, ours) = UnixStream::pair().unwrap();
        for event in std::iter::once(&json!({"event": "start-file", "playlist_entry_id": 1})).chain(events) {
            writeln!(mpv_side, "{event}").unwrap();
        }
        drop(mpv_side);
        drop(watch(&mpv, ours));
        *mpv.writer.lock().unwrap() = None;
        let mut commands = String::new();
        to_mpv.read_to_string(&mut commands).unwrap();
        (heard.try_iter().collect(), commands)
    }

    #[test]
    fn a_video_stopped_in_its_credits_is_watched() {
        let at = |at: f64| json!({"event": "property-change", "id": 1, "data": at});
        let length = json!({"event": "property-change", "id": 3, "data": 1440.});
        let stop = json!({"event": "end-file", "reason": "stop"});
        // An anime episode whose ending starts at 87.5%: Jellyfin counts a
        // video as played only past 90%.
        let chapters = || vec![(0., "Opening".into()), (90., "Part A".into()), (1260., "Ending".into()), (1350., "Preview".into())];
        let stopped = |events: &[Value]| resumed_as(0., chapters(), &[std::slice::from_ref(&length), events, std::slice::from_ref(&stop)].concat()).0.last().copied();
        assert_eq!(stopped(&[at(1265.)]), Some((STOPPED, 1440., false)));
        // Short of the ending, where it is.
        assert_eq!(stopped(&[at(1200.)]), Some((STOPPED, 1200., false)));
        // No ending chapter: the last 30 s are the credits.
        let reports = resumed_as(0., Vec::new(), &[length.clone(), at(1415.), stop.clone()]).0;
        assert_eq!(reports.last().copied(), Some((STOPPED, 1440., false)));
        // With no length known, nothing is guessed.
        assert_eq!(resumed_as(0., chapters(), &[at(1265.), stop.clone()]).0.last().copied(), Some((STOPPED, 1265., false)));
    }

    #[test]
    fn a_resume_from_the_keyframe_before_never_moves_the_bookmark_back() {
        let at = |at: f64| json!({"event": "property-change", "id": 1, "data": at});
        let restart = json!({"event": "playback-restart"});
        let seek = json!({"event": "seek"});
        let stop = json!({"event": "end-file", "reason": "stop"});
        let stopped = |start: f64, events: &[Value]| resumed(start, &[events, std::slice::from_ref(&stop)].concat()).0.last().copied();
        // As mpv told it on the TV: the start seek, the place asked for, the
        // first frame from the keyframe 9 s before, then stopped before 764.
        let start = [seek.clone(), at(764.), restart.clone(), at(755.05), at(760.)];
        let (reports, commands) = resumed(764., &[&start[..], std::slice::from_ref(&stop)].concat());
        assert_eq!(reports, [(PLAYING, 764., false), (STOPPED, 764., false)]);
        // Nothing is sent to mpv: `hr-seek=no` stays with this file alone.
        assert!(commands.is_empty());
        let held = Some((STOPPED, 764., false));
        // The place asked for coming after the first frame; a keyframe far
        // back; a real frame at exactly the second asked for.
        assert_eq!(stopped(764., &[seek.clone(), restart.clone(), at(764.), at(755.05)]), held);
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(700.)]), held);
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(764.)]), held);
        // A seek (the viewer's, or mpv's own keys): where mpv is once it has
        // finished, back or forward, before the first frame or after.
        assert_eq!(stopped(764., &[&start[..], &[seek.clone(), at(758.), restart.clone(), at(758.)]].concat()), Some((STOPPED, 758., false)));
        assert_eq!(stopped(764., &[&start[..], &[seek.clone(), restart.clone(), at(0.)]].concat()), Some((STOPPED, 0., false)));
        assert_eq!(stopped(764., &[seek.clone(), at(764.), seek.clone(), restart.clone(), at(700.)]), Some((STOPPED, 700., false)));
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(764.), seek.clone(), restart.clone(), at(700.)]), Some((STOPPED, 700., false)));
        // Until that seek has finished, and mpv has said where it is now,
        // mpv's place is from before it.
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(740.), seek.clone(), at(741.)]), held);
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(760.), seek.clone(), restart.clone()]), held);
        // A seek's target, given before it is there, ends nothing: not a
        // second one before the first frame, nor one after another's restart.
        assert_eq!(stopped(764., &[seek.clone(), at(764.), seek.clone(), at(900.), at(760.)]), held);
        assert_eq!(stopped(764., &[&start[..], &[seek.clone(), restart.clone(), seek.clone(), at(758.)]].concat()), held);
        assert_eq!(stopped(764., &[seek.clone(), at(764.), seek.clone(), at(600.), restart.clone(), at(601.)]), Some((STOPPED, 601., false)));
        // Paused: mpv gives the seek's place during it and nothing after.
        assert_eq!(stopped(764., &[&start[..], &[seek.clone(), at(700.), restart.clone()]].concat()), Some((STOPPED, 700., false)));
        assert_eq!(stopped(764., &[seek.clone(), at(764.), restart.clone(), at(760.), seek.clone(), restart.clone(), at(900.)]), Some((STOPPED, 900., false)));
        // Played past it: where it is from then on, even short of it again.
        assert_eq!(stopped(764., &[&start[..], &[at(764.6), at(770.)]].concat()), Some((STOPPED, 770., false)));
        assert_eq!(stopped(764., &[&start[..], &[at(770.), at(761.)]].concat()), Some((STOPPED, 761., false)));
        assert_eq!(stopped(764., &[&start[..], &[at(770.), seek.clone(), restart.clone(), at(761.)]].concat()), Some((STOPPED, 761., false)));
        assert_eq!(stopped(764., &[&start[..], &[at(770.), seek.clone(), at(761.)]].concat()), Some((STOPPED, 761., false)));
        // Stopped before the first frame: the saved place.
        assert_eq!(stopped(764., &[seek.clone(), at(764.)]), held);
        assert_eq!(stopped(764., &[at(764.)]), held);
        // A start mpv never seeked (it refused): nothing to hold.
        assert_eq!(stopped(764., &[at(764.), restart.clone(), at(3.), seek.clone(), restart.clone(), at(600.)]), Some((STOPPED, 600., false)));
        assert_eq!(stopped(764., &[at(764.), restart.clone(), at(3.)]), Some((STOPPED, 3., false)));
        // From the beginning: nothing held.
        let (reports, commands) = resumed(0., &[seek, at(0.), restart, at(3.), stop]);
        assert_eq!(reports, [(PLAYING, 0., false), (STOPPED, 3., false)]);
        assert!(commands.is_empty());
    }

    #[test]
    fn no_frames_or_no_spacing_is_no_preview() {
        let session = Session { token: "t".into(), user_id: "u".into() };
        let sheet = |count, interval| Trickplay { width: 320, tile_width: 320, tile_height: 180, columns: 10, rows: 10, count, interval };
        // Answered before any request is made.
        assert_eq!(preview(&session, "abc", &sheet(0, 10.), 5.), None);
        assert_eq!(preview(&session, "abc", &sheet(200, 0.), 5.), None);
        assert_eq!(preview(&session, "abc", &sheet(200, f64::NAN), 5.), None);
    }

    #[test]
    fn preview_sheets_take_jellyfins_numbers_without_overflowing_or_spinning() {
        let sheet = |columns, rows, tile_width, tile_height| Trickplay { width: 320, tile_width, tile_height, columns, rows, count: 100, interval: 10. };
        let usual = sheet(10, 10, 320, 180);
        assert_eq!(per_sheet(&usual), Some(100));
        let frames = frames_on_sheet(&usual, 100, 3200, 1800);
        assert_eq!(frames.len(), 100);
        assert_eq!(frames[11], (11, 320, 180));
        // A sheet that came back smaller: only the frames on it.
        assert_eq!(frames_on_sheet(&usual, 100, 3200, 900).len(), 50);
        // Zeros, and sizes that would overflow or take minutes.
        assert_eq!(per_sheet(&sheet(0, 10, 320, 180)), None);
        assert_eq!(per_sheet(&sheet(65535, 65535, 1, 1)), None);
        assert_eq!(per_sheet(&sheet(u32::MAX, 2, 1, 1)), None);
        assert!(frames_on_sheet(&sheet(10, 10, 0, 180), 100, 3200, 1800).is_empty());
        let huge = sheet(10, 10, u32::MAX / 3, u32::MAX / 3);
        assert!(frames_on_sheet(&huge, 100, u32::MAX, u32::MAX).iter().all(|(_, x, _)| *x <= u32::MAX - huge.tile_width));
    }

    #[test]
    fn a_load_mpv_refuses_gives_the_video_up() {
        let heard = heard(&[(5, None)], &[json!({"request_id": 5, "error": "loading failed"})]);
        assert_eq!(heard, ["5 over, Stopped"]);
    }

    #[test]
    fn the_first_position_goes_out_only_once_mpv_has_one_and_the_end_says_finished() {
        let events = [
            json!({"request_id": 7, "error": "success", "data": {"playlist_entry_id": 1}}),
            json!({"event": "start-file", "playlist_entry_id": 1}),
            // mpv answers the observation at once, before the file has opened.
            json!({"event": "property-change", "id": 1, "data": null}),
            json!({"event": "property-change", "id": 3, "data": 12.6}),
            json!({"event": "property-change", "id": 1, "data": 12.5}),
            json!({"event": "end-file", "reason": "eof"}),
        ];
        assert_eq!(heard(&[(7, None)], &events), ["7 Opening", "7 at 12.5", "7 over, Finished"]);
        // Stopped rather than played to the end: not finished.
        let stopped = [events[0].clone(), events[1].clone(), events[4].clone(), json!({"event": "end-file", "reason": "stop"})];
        assert_eq!(heard(&[(7, None)], &stopped), ["7 Opening", "7 at 12.5", "7 over, Stopped"]);
    }

    #[test]
    fn a_stream_that_stops_coming_is_cut_not_finished() {
        // mpv says "eof" both when the stream stops partway
        // (measured: at 19.1 s of a 60 s file served with its full length but
        // cut off at a third) and when the file really is played out.
        let ended_at = |position: f64, duration: f64, reason: &str| {
            let events = [
                json!({"request_id": 7, "error": "success", "data": {"playlist_entry_id": 1}}),
                json!({"event": "start-file", "playlist_entry_id": 1}),
                json!({"event": "property-change", "id": 3, "data": duration}),
                json!({"event": "property-change", "id": 1, "data": position}),
                json!({"event": "end-file", "reason": reason}),
            ];
            heard(&[(7, None)], &events).pop().unwrap()
        };
        assert_eq!(ended_at(19.125, 60., "eof"), "7 over, Cut");
        assert_eq!(ended_at(59.916667, 60., "eof"), "7 over, Finished");
        // Into the credits counts as watched to the end.
        assert_eq!(ended_at(1420., 1440., "eof"), "7 over, Finished");
        assert_eq!(ended_at(600., 1440., "eof"), "7 over, Cut");
        // The credits allowance is 30 s at most, and less for a short video.
        assert_eq!(ended_at(1409., 1440., "eof"), "7 over, Cut");
        assert_eq!(ended_at(31., 60., "eof"), "7 over, Cut");
        assert_eq!(ended_at(2., 25., "eof"), "7 over, Cut");
        assert_eq!(ended_at(24.2, 25., "eof"), "7 over, Finished");
        // A 2 s clip at 5 fps: its last frame is at 1.8 s.
        assert_eq!(ended_at(1.8, 2., "eof"), "7 over, Finished");
        // No length known: no telling a cut from the end, so neither.
        assert_eq!(ended_at(19., 0., "eof"), "7 over, Stopped");
        // mpv giving up on a stream that was playing.
        assert_eq!(ended_at(600., 1440., "error"), "7 over, Cut");
        // Put away by the viewer: nothing to say, wherever it was.
        assert_eq!(ended_at(600., 1440., "stop"), "7 over, Stopped");
        assert_eq!(ended_at(600., 1440., "quit"), "7 over, Stopped");
    }

    #[test]
    fn a_stream_that_runs_dry_and_a_seek_that_waits_are_one_standstill() {
        let is = |id: u64, data: bool| json!({"event": "property-change", "id": id, "data": data});
        let events = [
            json!({"event": "start-file", "playlist_entry_id": 1}),
            // Said at once on observing them: nothing to tell.
            is(5, false),
            is(6, false),
            is(5, true),
            // A seek while it is dry, which then waits on its own.
            is(6, true),
            is(5, false),
            is(6, false),
        ];
        assert_eq!(heard(&[(7, Some(1))], &events), ["7 Opening", "7 Stalled(true)", "7 Stalled(false)"]);
    }

    #[test]
    fn a_stream_that_never_opened_is_said_so() {
        // Measured: mpv's end for a URL nothing answers on.
        let events = [
            json!({"request_id": 7, "error": "success", "data": {"playlist_entry_id": 1}}),
            json!({"event": "start-file", "playlist_entry_id": 1}),
            json!({"event": "property-change", "id": 1, "data": null}),
            json!({"event": "end-file", "reason": "error", "file_error": "loading failed"}),
        ];
        assert_eq!(heard(&[(7, None)], &events), ["7 Opening", "7 over, NotOpened"]);
    }

    #[test]
    fn a_load_replaced_before_it_started_is_over() {
        // Two loads went out; mpv started the second, so the first never will.
        let events = [json!({"event": "start-file", "playlist_entry_id": 2}), json!({"event": "property-change", "id": 1, "data": 3.0})];
        assert_eq!(heard(&[(1, Some(1)), (2, Some(2))], &events), ["1 over, Stopped", "2 Opening", "2 at 3"]);
    }

    #[test]
    fn a_spare_that_keeps_dying_is_tried_again_less_and_less_often() {
        let waits: Vec<u64> = (0..10).map(|deaths| spare::spare_wait(deaths).as_secs()).collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 320, 600, 600, 600]);
    }

    #[test]
    fn a_spare_mpv_opens_its_window_minimized() {
        let socket = std::path::Path::new("/run/test/molcajete-mpv-spare-0.sock");
        let spare = mpv_args(socket, true);
        let fresh = mpv_args(socket, false);
        assert!(spare.contains(&"--window-minimized=yes".into()));
        assert!(!fresh.contains(&"--window-minimized=yes".into()));
        for args in [&spare, &fresh] {
            assert!(args.contains(&"--force-window=immediate".into()));
            assert!(args.contains(&"--quiet".into()));
            // Idle between videos, so the next episode goes into the same window.
            assert!(args.contains(&"--idle=yes".into()));
            assert!(args.contains(&"--gpu-api=opengl".into()));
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
            "start=%2%95,hr-seek=%2%no,force-media-title=%18%Me, Myself [and I],alang=%6%eng,en,sid=%2%no"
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

    /// What the reader makes of `text` from mpv's socket, for a video waiting.
    fn heard_text(text: &str) {
        use std::io::Write as _;
        let mpv = Mpv::new(0);
        let (reports, _kept) = std::sync::mpsc::channel();
        mpv.queue.lock().unwrap().waiting.push_back(Video {
            playback: 1,
            entry: Some(1),
            start: 0.,
            chapters: Vec::new(),
            choice: None,
            reports,
            on_event: std::sync::Arc::new(|_, _| {}),
        });
        let (mut mpv_side, ours) = UnixStream::pair().unwrap();
        let writer = {
            let text = text.to_string();
            std::thread::spawn(move || {
                let _ = mpv_side.write_all(text.as_bytes());
            })
        };
        drop(watch(&mpv, ours));
        let _ = writer.join();
    }

    #[test]
    fn bad_words_from_mpv_never_panic() {
        let events = json!([
            {"request_id": 1, "error": "success", "data": {"playlist_entry_id": 1}},
            {"event": "start-file", "playlist_entry_id": 1},
            {"event": "property-change", "id": 4, "name": "track-list", "data": [
                {"id": 1, "type": "audio", "lang": "jpn", "title": "Stereo", "demux-channel-count": 2, "selected": true},
                {"id": 2, "type": "sub", "lang": "eng", "forced": true}
            ]},
            {"event": "property-change", "id": 3, "name": "duration", "data": 1440.5},
            {"event": "property-change", "id": 1, "name": "time-pos", "data": 12.25},
            {"event": "property-change", "id": 2, "name": "pause", "data": false},
            {"event": "end-file", "reason": "eof", "playlist_entry_id": 1}
        ]);
        let lines = |value: &Value| match value {
            Value::Array(events) => events.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n",
            other => format!("{other}\n"),
        };
        for value in crate::fuzz::values(&events) {
            heard_text(&lines(&value));
            if let Some(list) = value.get(2).and_then(|event| event.get("data")) {
                tracks(list);
            }
        }
        for text in crate::fuzz::texts(&lines(&events)) {
            heard_text(&text);
        }
    }

    /// Reads mpv's per-file option list back: `key=%n%value` pairs, `n`
    /// bytes long, joined by commas.
    fn read_options(text: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let (key, after) = rest.split_once('=').expect("key=");
            let after = after.strip_prefix('%').expect("quoted");
            let (length, after) = after.split_once('%').expect("length");
            let length: usize = length.parse().expect("a byte count");
            out.push((key.to_string(), after[..length].to_string()));
            rest = after[length..].strip_prefix(',').unwrap_or(&after[length..]);
        }
        out
    }

    #[test]
    fn any_title_comes_through_mpvs_option_list_whole() {
        for title in ["Frieren", "Love, Death & Robots", "a=b,c=d", "100% [Pilot] {x}", "ōkami: 狼 🎮", "%5%trick", ""] {
            let options = file_options(1234, title, &[("alang", "jpn,ja".into()), ("sid", "no".into())]);
            assert_eq!(
                read_options(&options),
                [
                    ("start".to_string(), "1234".to_string()),
                    ("hr-seek".into(), "no".into()),
                    ("force-media-title".into(), title.into()),
                    ("alang".into(), "jpn,ja".into()),
                    ("sid".into(), "no".into()),
                ],
                "{title:?}"
            );
        }
        for title in crate::fuzz::texts("Frieren: Beyond Journey's End, S1:E6 \"The Hero\" (100%)") {
            assert_eq!(read_options(&file_options(0, &title, &[]))[1].1, title);
        }
    }

    #[test]
    fn a_spare_closed_for_a_rest_comes_back_at_once_once_the_rest_is_over() {
        use spare::{AfterSpare, after_spare};
        // Used for a video: the next one at once.
        assert_eq!(after_spare(true, false, false), AfterSpare::Successor);
        assert_eq!(after_spare(true, true, true), AfterSpare::Successor);
        // Died unused: again after a pause, so an mpv that cannot start is
        // not started over and over.
        assert_eq!(after_spare(false, false, false), AfterSpare::Retry);
        // Closed for a rest that goes on: none until it ends.
        assert_eq!(after_spare(false, true, true), AfterSpare::Wait);
        assert_eq!(after_spare(false, false, true), AfterSpare::Wait);
        // Closed for a rest that ended while it was still closing (home came
        // back within its quit grace, and the new spare found the slot
        // taken): the next one now, not as a death 5 s later.
        assert_eq!(after_spare(false, true, false), AfterSpare::Successor);
    }
}
