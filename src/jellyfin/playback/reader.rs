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

/// How far past a resume's saved position playing must be to have reached
/// it. mpv can give back the position asked for, exactly, before it has
/// landed anywhere; a position this far past it is real.
const PASSED: f64 = 0.5;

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
    /// The saved position of a resume, until playing passes it or anything
    /// seeks. A resume starts at the keyframe before it (`file_options`),
    /// and stopping in those seconds must not move the bookmark back, or
    /// clear it.
    resume: Option<f64>,
    /// mpv's `seek` events for this video: the first is its start.
    seeks: u32,
    /// A seek other than the start's has finished: the hold ends with the
    /// next position, where mpv now is.
    moved: bool,
    /// A seek is on its way (a `seek` without its `playback-restart` yet):
    /// mpv's positions meanwhile can be its target, or where it landed.
    seeking: bool,
    /// mpv has given a position since its last `seek` event: one from that
    /// seek, not from before it.
    fresh: bool,
    /// Out of video to play (a stream that has not kept up), and on the way
    /// to where a seek went, which from a stream can take as long.
    dry: bool,
    jumping: bool,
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
            dry: false,
            jumping: false,
            duration: 0.,
            playing: false,
            told: Instant::now(),
            reported: Instant::now(),
            tracks: Vec::new(),
            picked,
            seeks: 0,
            moved: false,
            seeking: false,
            fresh: false,
        }
    }

    /// Where Jellyfin is told the video is: no less than a resume's saved
    /// position while it holds, else where mpv says.
    fn reported_position(&self) -> f64 {
        self.resume.map_or(self.position, |saved| self.position.max(saved))
    }

    /// mpv says the video is at `at`. Once no seek is on its way: after a
    /// seek other than the start's, or past the saved position, the hold is
    /// over.
    fn heard_position(&mut self, at: f64) {
        self.position = at;
        if !self.seeking && (self.moved || self.resume.is_some_and(|saved| at >= saved + PASSED)) {
            self.resume = None;
        }
        self.fresh = true;
    }

    /// mpv has started a seek.
    fn heard_seek(&mut self) {
        self.seeks = self.seeks.saturating_add(1);
        self.seeking = true;
        self.fresh = false;
    }

    /// mpv has finished a seek, or started playing (`playback-restart`).
    /// Held only after the start's seek alone: after any other (the
    /// viewer's, mpv's own keys, a chapter), or with no seek at all (mpv
    /// refused the start), the place is where mpv is from its next
    /// position on, as for any seek.
    fn heard_restart(&mut self) {
        self.seeking = false;
        if self.seeks != 1 {
            // Paused, mpv may have nothing new to say after this: the
            // position it gave during the seek is where it is.
            if self.fresh {
                self.resume = None;
            }
            self.moved = true;
        }
    }

    /// The video is over: Jellyfin hears where it stopped, and the controls
    /// that it has, and how.
    ///
    /// Stopped in the credits (or the next episode chosen from its card,
    /// there), it is watched: Jellyfin hears it stopped at the end, since it
    /// counts only past 90% as played, and an anime's ending chapter can
    /// start at 87%.
    pub(super) fn finish(self, ended: Ended) {
        let through = crate::player::credits_start(&self.video.chapters, self.duration).is_some_and(|at| self.position >= at);
        let position = if through { self.duration } else { self.reported_position() };
        let _ = self.video.reports.send((STOPPED, position, self.paused));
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
    let mut keys = keys::Keys::default();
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
                if let Some(now) = &now {
                    (now.video.on_event)(now.video.playback, PlayerEvent::Opening);
                }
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
            Some("seek") => {
                if let Some(now) = now.as_mut() {
                    now.heard_seek();
                }
            }
            Some("client-message") if event["args"][0] == "clicked" => {
                if let Some(now) = now.as_ref() {
                    (now.video.on_event)(now.video.playback, PlayerEvent::Clicked);
                }
            }
            Some("client-message") if event["args"][0] == "key" => {
                if let Some(now) = now.as_ref()
                    && let Some((key, held)) = keys.heard(event["args"][1].as_str().unwrap_or_default(), Instant::now())
                {
                    (now.video.on_event)(now.video.playback, PlayerEvent::Key(key, held));
                }
            }
            Some("playback-restart") => {
                if let Some(now) = now.as_mut() {
                    now.heard_restart();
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
                            now.heard_position(at);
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
                    Some(id @ (5 | 6)) => {
                        let is = event["data"].as_bool().unwrap_or(false);
                        let before = now.dry || now.jumping;
                        *if id == 5 { &mut now.dry } else { &mut now.jumping } = is;
                        let stalled = now.dry || now.jumping;
                        if stalled != before {
                            (now.video.on_event)(now.video.playback, PlayerEvent::Stalled(stalled));
                        }
                    }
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
                if now.playing && !matches!(event["id"].as_u64(), Some(4..=6)) && now.told.elapsed() >= Duration::from_millis(250) {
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
