//! Following mpv over its socket: each video from its start to its end,
//! its position, pauses and tracks, told on to the controls and to Jellyfin.

use super::*;

/// How far short of its length a video may end and still count as played to
/// the end: a stream lost in the credits still goes on to the next episode,
/// and mpv's last position is the last frame's, which can come well before
/// the length in a slow-moving video. At most `END_SLACK`, at most
/// `END_SHARE` of a short video, but never under `END_FLOOR`.
const END_SLACK: f64 = 30.;
const END_SHARE: f64 = 0.05;
const END_FLOOR: f64 = 2.;

/// How far before a resume's saved position its keyframe start may land and
/// still be reported as the saved position (`Now::reported_position`): more
/// than the gap between keyframes in any usual encode.
const RESUME_SLACK: f64 = 20.;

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
    /// The saved position of a resume, until playing reaches it. A resume
    /// starts at the keyframe before it (`file_options`), and stopping in
    /// those few seconds must not move the bookmark back, or clear it.
    resume: Option<f64>,
    /// The first frame is in (mpv's first `playback-restart`).
    restarted: bool,
}

impl Now {
    fn new(video: Video) -> Now {
        let _ = video.reports.send((PLAYING, video.start, false));
        let picked = video.choice.is_none();
        Now {
            position: video.start,
            resume: Some(video.start).filter(|start| *start > 0.),
            video,
            paused: false,
            duration: 0.,
            playing: false,
            told: Instant::now(),
            reported: Instant::now(),
            tracks: Vec::new(),
            picked,
            restarted: false,
        }
    }

    /// Where Jellyfin is told the video is: the saved position while the
    /// video is just short of it, in the seconds a keyframe start goes
    /// back. Anywhere farther back (the viewer went back) is where it is.
    fn reported_position(&self) -> f64 {
        match self.resume {
            Some(saved) if (saved - RESUME_SLACK..saved).contains(&self.position) => saved,
            _ => self.position,
        }
    }

    /// The video is over: Jellyfin hears where it stopped, and the controls
    /// that it has, and how.
    pub(super) fn finish(self, ended: Ended) {
        let _ = self.video.reports.send((STOPPED, self.reported_position(), self.paused));
        (self.video.on_event)(self.video.playback, PlayerEvent::Exited { ended });
    }

    /// What mpv's `end-file` reason means for this video. mpv says "eof" as
    /// much for a stream that stopped coming as for one played out, so only
    /// an end at its length is a finish. With no length known there is no
    /// telling: nothing plays on after it, and nothing is said. (mpv reads
    /// the length when it opens a file, before it has a position.)
    fn ended(&self, reason: Option<&str>) -> Ended {
        match reason {
            Some("eof") if self.duration <= 0. => Ended::Stopped,
            Some("eof") if self.position < self.duration - END_SLACK.min(self.duration * END_SHARE).max(END_FLOOR) => Ended::Cut,
            Some("eof") => Ended::Finished,
            Some("error") if self.playing => Ended::Cut,
            Some("error") => Ended::NotOpened,
            _ => Ended::Stopped,
        }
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
                    old.finish(Ended::Stopped);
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
                    let ended = old.ended(event["reason"].as_str());
                    old.finish(ended);
                }
                // Nothing more to play: closed unless something comes soon.
                let queue = mpv.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if queue.waiting.is_empty() {
                    mpv.close_when_idle(&queue);
                }
            }
            // The first frame is in: positions from now on are where it is.
            Some("playback-restart") => {
                if let Some(now) = now.as_mut() {
                    now.restarted = true;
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
                            // Before the first frame mpv gives the place it
                            // was asked for, not where it landed.
                            if now.restarted && now.resume.is_some_and(|saved| at >= saved) {
                                now.resume = None;
                            }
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
            let _ = now.video.reports.send((PROGRESS, now.reported_position(), now.paused));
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
