//! Controls drawn over a playing video: title, a timeline with chapter marks,
//! scrubbing with preview frames, pause. They show on any button press and
//! fade away a few seconds later.
//!
//! Some things come up on their own, with the controls hidden: "Skip opening"
//! while an opening chapter plays, a card for the next episode when the
//! credits start. X opens a panel of audio and subtitle tracks.
//!
//! From the press that starts a video until mpv says it is playing, a
//! "Starting" card covers the screen, so the press is answered at once and
//! mpv's empty black window is never seen.

use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, Context, Entity, ObjectFit, PathBuilder, Window, canvas, div, hsla, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb,
};

use crate::{
    choices::Pick,
    icons::{self, Button},
    input::Nav,
    jellyfin::{Episode, Media, Track},
    motion::{self, Highlight, Presence, Tween, mix},
    pictures::Pictures,
};

const TEXT: u32 = 0xcdd6f4;
const SUBTEXT: u32 = 0xa6adc8;
const OVERLAY: u32 = 0x585b70;
const LAVENDER: u32 = 0xb4befe;
const GREEN: u32 = 0xa6e3a1;

/// How long the controls stay after the last button press.
const SHOW_FOR: Duration = Duration::from_secs(4);
/// Paused, they stay longer, then go too so a paused frame is not burned in
/// next to bright controls.
const PAUSED_SHOW_FOR: Duration = Duration::from_secs(45);
/// A scrub is applied when the stick has been still this long.
pub const SCRUB_SETTLE: Duration = Duration::from_millis(900);
/// Scrub steps grow while a direction is held: 10 s, then 30 s after 1.5 s,
/// then 60 s after 3 s.
const SCRUB_STEPS: [(Duration, f64); 3] =
    [(Duration::from_millis(3000), 60.), (Duration::from_millis(1500), 30.), (Duration::ZERO, 10.)];
/// Presses closer together than this are one hold. A held stick repeats
/// every 150 ms after a 380 ms wait (input.rs).
const HOLD_GAP: Duration = Duration::from_millis(450);
/// How long "Skip opening" stays up.
const SKIP_FOR: Duration = Duration::from_secs(8);
/// The next episode starts this many seconds after its card appears.
const COUNTDOWN: f64 = 10.;
/// Without an ending chapter, the next episode card comes this long before
/// the end.
const CREDITS_FALLBACK: f64 = 30.;
/// The tracks panel closes itself after this long untouched.
const PANEL_FOR: Duration = Duration::from_secs(30);
/// How long a short message in the corner stays.
const NOTE_FOR: Duration = Duration::from_secs(3);
/// A jump of the position by more than this many seconds (a seek, a chapter,
/// the first report) glides the timeline there; less is just playing on.
const GLIDE_OVER: f64 = 2.;
/// Right after a seek from here, mpv can still report where it was for a
/// moment. Reports this far from the seek are ignored for this long, so the
/// timeline does not glide back and then forward again.
const SEEK_GRACE: Duration = Duration::from_millis(600);
const SEEK_SLACK: f64 = 3.;

/// How long the video is: `duration` once mpv has said, before that what
/// the resume point (in seconds) and progress (0 to 1) imply, or 0.
fn length(duration: f64, resume: f64, progress: Option<f32>) -> f64 {
    if duration > 0. {
        return duration;
    }
    match progress {
        Some(done) if done > 0. && resume > 0. => resume / done as f64,
        _ => 0.,
    }
}

/// Whether mpv reporting `position` at `now` is it still telling where it
/// was before the seek to `seeking` from here went through.
fn stale(seeking: Option<(f64, Instant)>, position: f64, now: Instant) -> bool {
    seeking.is_some_and(|(to, at)| now.saturating_duration_since(at) < SEEK_GRACE && (position - to).abs() > SEEK_SLACK)
}

/// A pop-up (the skip pill, the next episode card): fades in and rises a
/// little as it comes, and fades out when sent away.
fn pop() -> Presence {
    Presence::entering_at(motion::ENTER, motion::LEAVE, Instant::now())
}

/// How far a pop-up still has to rise into place, in 1080p units.
const POP_RISE: f32 = 24.;

/// How long the "Starting" card waits for mpv to say it is playing before it
/// gets out of the way anyway: a video that plays but never reports (its
/// control socket did not open) must not stay covered.
const START_CARD_FOR: Duration = Duration::from_secs(20);
/// One turn of the spinner on the "Starting" card.
const SPIN: Duration = Duration::from_millis(1100);

/// A video on its way, from the press that started it until mpv first
/// reports a position, and then while its card fades away.
pub struct Start {
    since: Instant,
    /// The "Starting" card, over everything on a black backdrop.
    card: Presence,
    /// mpv has said it is playing.
    playing: bool,
    /// B was pressed: the card says it is stopping until mpv has gone.
    cancelled: bool,
}

impl Start {
    pub fn new(now: Instant) -> Start {
        Start { since: now, card: Presence::entering_at(motion::ENTER, motion::LEAVE, now), playing: false, cancelled: false }
    }

    /// Still waiting for mpv to play.
    pub fn waiting(&self) -> bool {
        !self.playing
    }

    /// mpv has reported its first position: the card goes.
    pub fn played(&mut self, now: Instant) {
        self.playing = true;
        self.card.hide_at(now);
    }

    /// The card gives up waiting after `START_CARD_FOR`; the start itself
    /// still waits for mpv.
    pub fn tick(&mut self, now: Instant) {
        if now.saturating_duration_since(self.since) >= START_CARD_FOR {
            self.card.hide_at(now);
        }
    }

    /// Nothing left to show: the card has faded away after mpv started.
    pub fn done_at(&self, now: Instant) -> bool {
        self.playing && self.card.gone_at(now)
    }
}

/// What a press does while a video is starting. Never anything on the home
/// screen: a second A must not start the video over.
#[derive(Debug, PartialEq)]
pub enum StartPress {
    /// B: give up on this video.
    Cancel,
    Ignore,
}

pub fn start_press(start: &Start, nav: Nav) -> StartPress {
    if nav == Nav::Back && !start.cancelled { StartPress::Cancel } else { StartPress::Ignore }
}

/// The next episode card while it is up.
struct NextCard {
    pop: Presence,
    /// Seconds until the next episode starts. Counts only while playing.
    left: f64,
    counted: Instant,
}

/// "Skip opening" while it is up, for the opening chapter `index`.
struct Skip {
    index: usize,
    since: Instant,
    pop: Presence,
}

/// The audio and subtitle panel while it is open.
struct Panel {
    /// 0 is audio, 1 is subtitles.
    column: usize,
    row: [usize; 2],
    touched: Instant,
    /// The focus ring, fading from row to row.
    ring: Highlight<(usize, usize)>,
}

/// A short message in the corner, such as the subtitle track.
struct Note {
    text: String,
    since: Instant,
    shown: Presence,
}

/// Where the timeline draws the played part and the knob, in seconds. Both
/// glide to a new spot (a seek, a chapter, a scrub step) and follow plain
/// playback directly. They start where the video starts, never at 0.
pub struct Timeline {
    played: Tween,
    knob: Tween,
}

impl Timeline {
    pub fn new(at: f64) -> Timeline {
        Timeline { played: Tween::new(at as f32, motion::SLIDE), knob: Tween::new(at as f32, motion::SLIDE) }
    }

    fn follow(tween: &mut Tween, to: f64, now: Instant) {
        let to = to as f32;
        if (to - tween.target()).abs() as f64 > GLIDE_OVER {
            tween.set_at(to, now);
        } else {
            // Playing on, even mid-glide: the glide still lands on time.
            tween.nudge_at(to, now);
        }
    }

    /// Brings both up to date with the position and, while scrubbing, the
    /// scrub point.
    pub fn update(&mut self, position: f64, scrub: Option<f64>, now: Instant) {
        Self::follow(&mut self.played, position, now);
        Self::follow(&mut self.knob, scrub.unwrap_or(position), now);
    }

    /// The end of the played part and the knob, at `now`.
    pub fn at(&self, now: Instant) -> (f64, f64) {
        (self.played.value_at(now) as f64, self.knob.value_at(now) as f64)
    }

    pub fn moving_at(&self, now: Instant) -> bool {
        self.played.moving_at(now) || self.knob.moving_at(now)
    }
}

/// A stand-in playback for screenshots (`MOLCAJETE_PREVIEW_PLAYER`): there is
/// no mpv, so the position moves on by itself and a picture stands in for
/// the video.
pub struct Demo {
    pub frame: Option<PathBuf>,
    ticked: Instant,
}

impl Demo {
    pub fn new(frame: Option<PathBuf>) -> Self {
        Demo { frame, ticked: Instant::now() }
    }
}

pub struct PlayerView {
    /// The pictures the controls draw (seek previews, the next episode),
    /// kept within a budget rather than for ever (pictures.rs).
    pictures: Entity<Pictures>,
    pub media: Media,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    /// Where a scrub would land, while scrubbing.
    pub scrub: Option<f64>,
    pub scrubbed_at: Instant,
    /// When the current run of scrub presses began, and its direction.
    scrub_hold: Option<(Instant, f64)>,
    pub preview: Option<(f64, PathBuf)>,
    /// The last scrub point, for the preview while it fades out.
    last_scrub: f64,
    last_input: Instant,
    note: Option<Note>,
    timeline: Timeline,
    /// Where a seek from here went, and when, while mpv catches up.
    seeking: Option<(f64, Instant)>,
    /// The whole overlay: out while mpv is behind something else.
    front: Presence,
    controls: Presence,
    pause_sign: Presence,
    scrubbing: Presence,
    /// False while mpv is not in front (the home screen is, say): the
    /// controls are an overlay above every window, so they hide then.
    pub in_front: bool,
    /// Since when the controls have been behind something else, as last
    /// seen by `tick`.
    behind_since: Option<Instant>,
    /// The file's audio and subtitle tracks, from mpv.
    pub tracks: Vec<Track>,
    panel: Option<Panel>,
    /// The panel as it was when closed, while it fades out.
    closed_panel: Option<Panel>,
    panel_shown: Presence,
    skip: Option<Skip>,
    /// Openings whose "Skip opening" has been used, dismissed or has timed
    /// out; it does not come back for them.
    skip_done: Vec<usize>,
    /// The episode after this one, once Jellyfin has said.
    pub up_next: Option<Episode>,
    next: Option<NextCard>,
    /// B on the next episode card: it stays away, and the end of the file
    /// does not start the next one either.
    next_dismissed: bool,
    pub demo: Option<Demo>,
    /// The video on its way, while it starts (see `Start`).
    start: Option<Start>,
}

impl PlayerView {
    pub fn new(media: Media, cx: &mut Context<Self>) -> Self {
        // Repaint for timeouts and the clock even when nothing is reported,
        // but only while something is on screen to change.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let ticked = this.update(cx, |view, cx| {
                    if view.wants_ticks() {
                        cx.notify();
                    }
                });
                if ticked.is_err() {
                    break;
                }
            }
        })
        .detach();
        let position = media.resume_ticks as f64 / 10_000_000.;
        let quick = || Presence::hidden(motion::QUICK, motion::QUICK);
        let panel = || Presence::hidden(motion::ENTER, motion::LEAVE);
        PlayerView {
            pictures: Pictures::new(cx, crate::pictures::PLAYER_BUDGET),
            media,
            position,
            duration: 0.,
            paused: false,
            scrub: None,
            scrubbed_at: Instant::now(),
            scrub_hold: None,
            preview: None,
            last_scrub: position,
            last_input: Instant::now(),
            note: None,
            timeline: Timeline::new(position),
            seeking: None,
            front: panel(),
            controls: panel(),
            pause_sign: quick(),
            scrubbing: quick(),
            // Shown once mpv takes the focus; until then the home screen is
            // still in front.
            in_front: false,
            behind_since: None,
            tracks: Vec::new(),
            panel: None,
            closed_panel: None,
            panel_shown: panel(),
            skip: None,
            skip_done: Vec::new(),
            up_next: None,
            next: None,
            next_dismissed: false,
            demo: None,
            start: None,
        }
    }

    /// Shows the "Starting" card until mpv says it is playing.
    pub fn starting_now(&mut self) {
        self.start = Some(Start::new(Instant::now()));
    }

    /// True from the press that started the video until mpv first reports.
    pub fn starting(&self) -> bool {
        self.start.as_ref().is_some_and(Start::waiting)
    }

    /// Whether controller presses are the video's rather than the home
    /// screen's: while it starts, and while mpv is in front as far as anyone
    /// knows (the window watcher or mpv's own reports). The made-up playback
    /// for screenshots gets them through `Home::nav` instead.
    pub fn takes_presses(&self) -> bool {
        self.demo.is_none() && (self.starting() || self.in_front)
    }

    /// A press while the video is starting.
    pub fn start_nav(&mut self, nav: Nav) -> StartPress {
        let Some(start) = self.start.as_mut() else { return StartPress::Ignore };
        let press = start_press(start, nav);
        if press == StartPress::Cancel {
            start.cancelled = true;
        }
        press
    }

    /// Whether the 250 ms timer should repaint: only while something is on
    /// screen that changes with time (the controls hiding, the clock, a
    /// message or pop-up timing out). A video playing with nothing over it,
    /// or behind the home screen, is left alone.
    fn wants_ticks(&self) -> bool {
        let shown = self.controls.up()
            || self.note.is_some()
            || self.skip.is_some()
            || self.next.is_some()
            || self.panel.is_some()
            || self.closed_panel.is_some();
        self.demo.is_some() || self.start.is_some() || (self.front.up() && shown)
    }

    pub fn visible(&self) -> bool {
        let limit = if self.paused || self.scrub.is_some() { PAUSED_SHOW_FOR } else { SHOW_FOR };
        self.last_input.elapsed() < limit
    }

    pub fn show(&mut self) {
        self.last_input = Instant::now();
    }

    /// How long the video is: mpv's word once it has said, before that what
    /// Jellyfin's resume point and progress imply, so the timeline starts
    /// at the right spot instead of at 0.
    fn length(&self) -> f64 {
        length(self.duration, self.media.resume_ticks as f64 / 10_000_000., self.media.progress)
    }

    /// A report from mpv. The first one means the video is playing: the
    /// "Starting" card goes, and mpv is in front (it took the focus when its
    /// window opened), whatever the window watcher, which looks only every
    /// 400 ms and more slowly under load, has seen yet.
    pub fn report(&mut self, position: f64, duration: f64, paused: bool) {
        if let Some(start) = self.start.as_mut().filter(|start| start.waiting()) {
            start.played(Instant::now());
            self.in_front = true;
            self.show();
        }
        if !stale(self.seeking, position, Instant::now()) {
            self.seeking = None;
            self.position = position;
        }
        self.duration = duration;
        if self.paused != paused {
            self.show();
        }
        self.paused = paused;
    }

    /// Notes a seek sent to mpv: the timeline glides there now.
    pub fn seeked(&mut self, to: f64) {
        self.position = to;
        self.seeking = Some((to, Instant::now()));
    }

    /// Puts a short message in the corner for a few seconds.
    pub fn say(&mut self, text: impl Into<String>) {
        let now = Instant::now();
        let shown = match self.note.take() {
            // A message replacing one still on screen keeps its place.
            Some(mut old) if !old.shown.gone_at(now) => {
                old.shown.show_at(now);
                old.shown
            }
            _ => Presence::entering_at(motion::ENTER, motion::LEAVE, now),
        };
        self.note = Some(Note { text: text.into(), since: now, shown });
    }

    pub fn hide(&mut self) {
        self.last_input = Instant::now() - PAUSED_SHOW_FOR * 2;
        self.scrub = None;
    }

    /// The chapter `at` falls in, by index.
    fn chapter_at(&self, at: f64) -> Option<usize> {
        self.media.chapters.iter().rposition(|(start, _)| *start <= at + 0.5)
    }

    /// Moves the scrub point one step. Steps grow while the direction is
    /// held, and start small again after a pause or a change of direction.
    pub fn scrub_by(&mut self, direction: f64) -> f64 {
        let now = Instant::now();
        let held = self.scrub.is_some() && self.scrubbed_at.elapsed() < HOLD_GAP;
        let began = match self.scrub_hold {
            Some((began, towards)) if held && towards == direction => began,
            _ => now,
        };
        self.scrub_hold = Some((began, direction));
        let step = SCRUB_STEPS.iter().find(|(after, _)| now - began >= *after).map_or(10., |(_, step)| *step);
        let from = self.scrub.unwrap_or(self.position);
        let limit = if self.length() > 0. { (self.length() - 1.).max(0.) } else { f64::MAX };
        let to = (from + direction * step).clamp(0., limit);
        self.scrub = Some(to);
        self.last_scrub = to;
        self.scrubbed_at = now;
        to
    }

    pub fn next_chapter(&self) -> Option<f64> {
        self.media.chapters.iter().map(|(start, _)| *start).find(|start| *start > self.position + 1.)
    }

    pub fn previous_chapter(&self) -> Option<f64> {
        let current = self.chapter_at(self.position)?;
        let start = self.media.chapters[current].0;
        // Within the first few seconds of a chapter, go to the one before.
        if self.position - start > 4. || current == 0 {
            Some(start)
        } else {
            Some(self.media.chapters[current - 1].0)
        }
    }

    /// Where the credits start: the first ending chapter in the second half,
    /// else 30 s before the end.
    fn credits_start(&self) -> Option<f64> {
        if self.duration <= 0. {
            return None;
        }
        self.media
            .chapters
            .iter()
            .skip(1)
            .find(|(start, name)| *start >= self.duration * 0.5 && is_ending(name))
            .map(|(start, _)| *start)
            .or_else(|| (self.duration > CREDITS_FALLBACK * 3.).then_some(self.duration - CREDITS_FALLBACK))
    }

    /// Brings the pop-ups up to date with the position. Called before every
    /// paint and before acting on a press.
    pub fn tick(&mut self) {
        let now = Instant::now();
        if let Some(start) = &mut self.start {
            start.tick(now);
            if start.done_at(now) {
                self.start = None;
            }
        }
        if let Some(demo) = &mut self.demo {
            if !self.paused {
                self.position = (self.position + demo.ticked.elapsed().as_secs_f64()).min(self.duration);
            }
            demo.ticked = Instant::now();
        }
        let in_front = self.in_front || self.demo.is_some();
        if in_front {
            self.behind_since = None;
        } else {
            self.behind_since.get_or_insert_with(Instant::now);
        }
        self.front.set_at(in_front, now);
        self.controls.set_at(self.visible() && self.panel.is_none(), now);
        self.pause_sign.set_at(self.paused, now);
        self.scrubbing.set_at(self.scrub.is_some(), now);
        self.timeline.update(self.position, self.scrub, now);
        if let Some(note) = &mut self.note {
            if note.since.elapsed() >= NOTE_FOR {
                note.shown.hide_at(now);
            }
            if note.shown.gone_at(now) {
                self.note = None;
            }
        }
        if self.panel_shown.gone_at(now) {
            self.closed_panel = None;
        }

        // Skip opening: up while an opening chapter plays, for SKIP_FOR.
        let opening = self.chapter_at(self.position).filter(|&index| {
            is_opening(&self.media.chapters[index].1) && index + 1 < self.media.chapters.len()
        });
        match &mut self.skip {
            None => {
                if let Some(index) = opening
                    && !self.skip_done.contains(&index)
                {
                    self.skip = Some(Skip { index, since: now, pop: pop() });
                }
            }
            Some(skip) if skip.pop.up() => {
                if skip.since.elapsed() >= SKIP_FOR {
                    self.skip_done.push(skip.index);
                    skip.pop.hide_at(now);
                } else if opening != Some(skip.index) {
                    skip.pop.hide_at(now);
                }
            }
            Some(skip) => {
                if skip.pop.gone_at(now) {
                    self.skip = None;
                }
            }
        }

        // The next episode: up from the credits on, counting down.
        let wants = self.up_next.is_some()
            && !self.next_dismissed
            && self.credits_start().is_some_and(|at| self.position >= at);
        // The countdown waits while the home screen is in front, so the
        // next episode never jumps in front of it.
        let counting = in_front && !self.paused && self.scrub.is_none() && self.panel.is_none();
        match &mut self.next {
            None => {
                if wants {
                    self.next = Some(NextCard { pop: pop(), left: COUNTDOWN, counted: now });
                }
            }
            Some(card) if card.pop.up() => {
                if wants {
                    if counting {
                        card.left -= card.counted.elapsed().as_secs_f64();
                    }
                    card.counted = Instant::now();
                } else {
                    card.pop.hide_at(now);
                }
            }
            Some(card) => {
                if card.pop.gone_at(now) {
                    self.next = None;
                }
            }
        }

        if self.panel.as_ref().is_some_and(|panel| panel.touched.elapsed() >= PANEL_FOR) {
            self.close_tracks();
        }
    }

    /// True while anything on screen is still moving, so another frame is
    /// wanted straight away.
    fn moving(&self, now: Instant) -> bool {
        let counting = self.next.as_ref().is_some_and(|card| card.pop.up())
            && (self.in_front || self.demo.is_some())
            && !self.paused
            && self.scrub.is_none()
            && self.panel.is_none();
        self.front.moving_at(now)
            || self.controls.moving_at(now)
            || self.pause_sign.moving_at(now)
            || self.scrubbing.moving_at(now)
            || self.panel_shown.moving_at(now)
            || self.timeline.moving_at(now)
            || self.panel.as_ref().is_some_and(|panel| panel.ring.moving_at(now))
            || self.note.as_ref().is_some_and(|note| note.shown.moving_at(now))
            || self.skip.as_ref().is_some_and(|skip| skip.pop.moving_at(now))
            || self.next.as_ref().is_some_and(|card| card.pop.moving_at(now))
            // The countdown ring empties smoothly.
            || counting
    }

    /// True while "Skip opening" can be pressed.
    pub fn skip_up(&self) -> bool {
        self.skip.as_ref().is_some_and(|skip| skip.pop.up())
    }

    /// Takes "Skip opening" away; with `skip`, returns where to seek to.
    pub fn close_skip(&mut self, skip: bool) -> Option<f64> {
        let up = self.skip.as_mut().filter(|up| up.pop.up())?;
        let index = up.index;
        up.pop.hide_at(Instant::now());
        self.skip_done.push(index);
        skip.then(|| self.media.chapters.get(index + 1).map(|(start, _)| *start)).flatten()
    }

    /// True while the next episode card can be pressed.
    pub fn next_up(&self) -> bool {
        self.next.as_ref().is_some_and(|card| card.pop.up())
    }

    /// Takes the next episode card away. With `play`, returns the episode
    /// to start now.
    pub fn close_next(&mut self, play: bool) -> Option<Media> {
        let card = self.next.as_mut().filter(|card| card.pop.up())?;
        card.pop.hide_at(Instant::now());
        self.next_dismissed = true;
        play.then(|| self.up_next.as_ref().map(|next| next.media.clone())).flatten()
    }

    /// The next episode, once its countdown has run out.
    pub fn next_due(&mut self) -> Option<Media> {
        // The same holds that stop the countdown: a render can reach zero
        // just before the tracks panel opens or a scrub starts.
        let held = self.paused || self.scrub.is_some() || self.panel.is_some() || !(self.in_front || self.demo.is_some());
        if !held && self.next.as_ref().is_some_and(|card| card.pop.up() && card.left <= 0.) {
            self.close_next(true)
        } else {
            None
        }
    }

    /// What to play when mpv has exited: the next episode, if the file
    /// played to its end, its card was not dismissed and the video was in
    /// front until it ended. (mpv closing hands the focus to the home screen
    /// a moment before its exit is heard, so a short while behind counts as
    /// in front.)
    pub fn next_after_end(&self, finished: bool) -> Option<Media> {
        let watching = self.behind_since.is_none_or(|since| since.elapsed() < Duration::from_secs(2));
        (finished && watching && !self.next_dismissed).then(|| self.up_next.as_ref().map(|next| next.media.clone())).flatten()
    }

    pub fn tracks_open(&self) -> bool {
        self.panel.is_some()
    }

    fn column(&self, column: usize) -> Vec<Option<&Track>> {
        if column == 0 {
            self.tracks.iter().filter(|track| track.audio).map(Some).collect()
        } else {
            // Subtitles start with "Off".
            std::iter::once(None).chain(self.tracks.iter().filter(|track| !track.audio).map(Some)).collect()
        }
    }

    fn chosen_row(&self, column: usize) -> usize {
        let rows = self.column(column);
        rows.iter().position(|track| track.is_some_and(|track| track.selected)).unwrap_or(0)
    }

    /// Opens the audio and subtitle panel at the current subtitle track.
    pub fn open_tracks(&mut self) {
        let column = if self.tracks.iter().any(|track| !track.audio) || !self.tracks.iter().any(|track| track.audio) { 1 } else { 0 };
        let row = [self.chosen_row(0), self.chosen_row(1)];
        self.panel = Some(Panel {
            column,
            row,
            touched: Instant::now(),
            ring: Highlight::at((column, row[column]), motion::QUICK),
        });
        self.closed_panel = None;
        self.panel_shown.show_at(Instant::now());
        self.scrub = None;
    }

    /// Closes the panel; it fades out.
    fn close_tracks(&mut self) {
        if let Some(panel) = self.panel.take() {
            self.closed_panel = Some(panel);
            self.panel_shown.hide_at(Instant::now());
        }
    }

    /// A press while the panel is open. Returns the track picked (or
    /// subtitles off), when one was.
    pub fn tracks_nav(&mut self, nav: Nav) -> Option<Pick> {
        let lengths = [self.column(0).len(), self.column(1).len()];
        let panel = self.panel.as_mut()?;
        panel.touched = Instant::now();
        match nav {
            Nav::Up => panel.row[panel.column] = panel.row[panel.column].saturating_sub(1),
            Nav::Down => panel.row[panel.column] = (panel.row[panel.column] + 1).min(lengths[panel.column].saturating_sub(1)),
            Nav::Left if lengths[0] > 0 => panel.column = 0,
            Nav::Right if lengths[1] > 0 => panel.column = 1,
            Nav::Back | Nav::Secondary => {
                self.close_tracks();
                return None;
            }
            Nav::Select => {
                let (column, row) = (panel.column, panel.row[panel.column]);
                let chosen = self.column(column).get(row).copied()?.cloned();
                let audio = column == 0;
                // Tick it now; mpv's own track list follows a moment later.
                for track in self.tracks.iter_mut().filter(|track| track.audio == audio) {
                    track.selected = chosen.as_ref().map(|chosen| chosen.id) == Some(track.id);
                }
                return Some(Pick { audio, track: chosen });
            }
            _ => {}
        }
        panel.ring.focus_at((panel.column, panel.row[panel.column]), Instant::now());
        None
    }
}

fn named(name: &str, words: &[&str]) -> bool {
    let name = name.trim().to_lowercase();
    words.iter().any(|word| {
        name.strip_prefix(word).is_some_and(|rest| {
            // "OP", "OP 2", "OP2", "Opening: ...", not "Operation".
            rest.is_empty() || rest.starts_with([' ', ':', '-', '(', '[']) || rest.chars().all(|c| c.is_ascii_digit())
        })
    })
}

/// An opening or intro chapter, worth skipping.
pub fn is_opening(name: &str) -> bool {
    named(name, &["opening", "intro", "op", "title sequence"])
}

/// An ending or credits chapter: the next episode can start.
pub fn is_ending(name: &str) -> bool {
    named(name, &["ending", "credits", "ed", "end credits", "closing credits", "outro"])
}

/// Language codes as files carry them (ISO 639-1, and 639-2 in both its
/// spellings), with the language's name.
const LANGUAGES: &[(&[&str], &str)] = &[
    (&["eng", "en"], "English"),
    (&["jpn", "ja"], "Japanese"),
    (&["spa", "es"], "Spanish"),
    (&["fre", "fra", "fr"], "French"),
    (&["ger", "deu", "de"], "German"),
    (&["ita", "it"], "Italian"),
    (&["por", "pt"], "Portuguese"),
    (&["rus", "ru"], "Russian"),
    (&["chi", "zho", "zh"], "Chinese"),
    (&["kor", "ko"], "Korean"),
    (&["ara", "ar"], "Arabic"),
    (&["hin", "hi"], "Hindi"),
    (&["dut", "nld", "nl"], "Dutch"),
    (&["swe", "sv"], "Swedish"),
    (&["nor", "no"], "Norwegian"),
    (&["nob", "nb"], "Norwegian Bokmål"),
    (&["dan", "da"], "Danish"),
    (&["fin", "fi"], "Finnish"),
    (&["pol", "pl"], "Polish"),
    (&["tur", "tr"], "Turkish"),
    (&["gre", "ell", "el"], "Greek"),
    (&["heb", "he"], "Hebrew"),
    (&["tha", "th"], "Thai"),
    (&["vie", "vi"], "Vietnamese"),
    (&["ind", "id"], "Indonesian"),
    (&["cze", "ces", "cs"], "Czech"),
    (&["hun", "hu"], "Hungarian"),
    (&["ukr", "uk"], "Ukrainian"),
    // The rest of the languages with two ISO 639-2 codes.
    (&["alb", "sqi", "sq"], "Albanian"),
    (&["arm", "hye", "hy"], "Armenian"),
    (&["baq", "eus", "eu"], "Basque"),
    (&["bur", "mya", "my"], "Burmese"),
    (&["geo", "kat", "ka"], "Georgian"),
    (&["ice", "isl", "is"], "Icelandic"),
    (&["mac", "mkd", "mk"], "Macedonian"),
    (&["mao", "mri", "mi"], "Maori"),
    (&["may", "msa", "ms"], "Malay"),
    (&["per", "fas", "fa"], "Persian"),
    (&["rum", "ron", "ro"], "Romanian"),
    (&["slo", "slk", "sk"], "Slovak"),
    (&["tib", "bod", "bo"], "Tibetan"),
    (&["wel", "cym", "cy"], "Welsh"),
];

/// Every code for the language `code` is in, when it is a known one.
pub fn language_codes(code: &str) -> Option<&'static [&'static str]> {
    let code = code.to_lowercase();
    LANGUAGES.iter().find(|(codes, _)| codes.contains(&code.as_str())).map(|(codes, _)| *codes)
}

pub fn language(code: &str) -> Option<&'static str> {
    let code = code.to_lowercase();
    LANGUAGES.iter().find(|(codes, _)| codes.contains(&code.as_str())).map(|(_, name)| *name)
}

/// How a track is named on screen: "English · 5.1", "Spanish · Latin America".
pub fn track_label(track: &Track) -> String {
    let lang = track.lang.as_deref().filter(|code| *code != "und");
    let language = lang.map(|code| language(code).map(String::from).unwrap_or_else(|| code.to_uppercase()));
    let mut parts = match (language, &track.title) {
        (Some(language), Some(title)) if title.to_lowercase().contains(&language.to_lowercase()) => vec![title.clone()],
        (Some(language), Some(title)) => vec![language, title.clone()],
        (Some(language), None) => vec![language],
        (None, Some(title)) => vec![title.clone()],
        (None, None) => vec![format!("Track {}", track.id)],
    };
    let said = parts.join(" ").to_lowercase();
    if track.audio
        && let Some(channels) = track.channels
    {
        let layout = match channels {
            1 => "Mono".to_string(),
            2 => "Stereo".to_string(),
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            n => format!("{n} channels"),
        };
        if !said.contains(&layout.to_lowercase()) {
            parts.push(layout);
        }
    }
    if track.forced && !said.contains("forced") {
        parts.push("Forced".into());
    }
    parts.join("  ·  ")
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}

/// The local time `from_now` seconds from now, as `10:42 PM`.
fn wall_clock(from_now: f64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64);
    let at: libc::time_t = now + from_now.max(0.) as i64;
    // SAFETY: localtime_r only writes the `tm` it is given.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&at, &mut tm) }.is_null() {
        return String::new();
    }
    let hour = if tm.tm_hour % 12 == 0 { 12 } else { tm.tm_hour % 12 };
    format!("{hour}:{:02} {}", tm.tm_min, if tm.tm_hour < 12 { "AM" } else { "PM" })
}

/// A controller button drawn as an outlined circle with its letter.
fn button(letter: &str, k: f32) -> impl IntoElement {
    let u = |x: f32| px(x * k);
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(u(36.))
        .rounded_full()
        .border_2()
        .border_color(rgb(TEXT))
        .text_size(u(22.))
        .text_color(rgb(TEXT))
        .child(letter.to_string())
}

/// A ring on a dim track: the bright part runs clockwise from `from` (in
/// turns, 0 at the top) for `share` of a turn, `stroke` thick in 1080p units.
fn arc_ring(diameter: f32, stroke: f32, from: f32, share: f32, color: u32, k: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let stroke = stroke * k;
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let center = (f32::from(bounds.origin.x) + width / 2., f32::from(bounds.origin.y) + height / 2.);
            let radius = width.min(height) / 2. - stroke;
            let arc = |from: f32, share: f32| {
                let steps = ((96. * share).ceil() as usize).max(2);
                let mut path = PathBuilder::stroke(px(stroke));
                for step in 0..=steps {
                    let turn = from + share * step as f32 / steps as f32;
                    let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * turn;
                    let at = point(px(center.0 + radius * angle.cos()), px(center.1 + radius * angle.sin()));
                    if step == 0 { path.move_to(at) } else { path.line_to(at) }
                }
                path.build()
            };
            if let Ok(path) = arc(0., 1.) {
                window.paint_path(path, rgb(OVERLAY));
            }
            if share > 0.
                && let Ok(path) = arc(from, share.min(1.))
            {
                window.paint_path(path, rgb(color));
            }
        },
    )
    .size(px(diameter * k))
}

/// A ring that empties clockwise from the top as `fraction` goes to 0.
fn ring(diameter: f32, fraction: f32, k: f32) -> impl IntoElement {
    arc_ring(diameter, 4., 0., fraction, TEXT, k)
}

impl PlayerView {
    fn controls(&self, k: f32, now: Instant) -> AnyElement {
        let u = |x: f32| px(x * k);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let shown = self.scrub.unwrap_or(self.position);
        let length = self.length();
        let fraction = |at: f64| if length > 0. { (at / length).clamp(0., 1.) as f32 } else { 0. };
        // The bar and knob glide; the numbers show where they are headed.
        let (played, knob) = self.timeline.at(now);
        let bar_width = 1680.;
        let chapter = self.chapter_at(shown).map(|index| self.media.chapters[index].1.clone()).filter(|name| !name.is_empty());

        // Timeline: track, played part, chapter marks, and the scrub point.
        let mut bar = div()
            .relative()
            .w(u(bar_width))
            .h(u(8.))
            .rounded_full()
            .bg(rgb(OVERLAY))
            .child(div().absolute().left_0().top_0().h_full().w(u(bar_width * fraction(played))).rounded_full().bg(rgb(LAVENDER)));
        for (start, _) in self.media.chapters.iter().skip(1) {
            bar = bar.child(div().absolute().top(u(-4.)).left(u(bar_width * fraction(*start) - 1.)).w(u(3.)).h(u(16.)).bg(rgb(TEXT)).rounded_full());
        }
        let knob_x = bar_width * fraction(knob);
        bar = bar.child(
            div()
                .absolute()
                .top(u(-11.))
                .left(u(knob_x - 15.))
                .size(u(30.))
                .rounded_full()
                .border_4()
                .border_color(rgb(TEXT))
                .bg(black),
        );

        // While scrubbing: a preview frame (when Jellyfin has them) and the
        // time. It fades out at the last scrub point.
        let scrubbing = self.scrubbing.value_at(now);
        let preview = (scrubbing > 0.).then(|| self.scrub.unwrap_or(self.last_scrub)).map(|at| {
            let frame = self.preview.as_ref().filter(|(when, _)| (when - at).abs() < 15.).map(|(_, path)| path.clone());
            let card_w = 360.;
            let left = (knob_x - card_w / 2.).clamp(0., bar_width - card_w);
            div()
                .absolute()
                .bottom(u(40. - 12. * (1. - scrubbing)))
                .left(u(left))
                .opacity(scrubbing)
                .w(u(card_w))
                .flex()
                .flex_col()
                .items_center()
                .gap(u(10.))
                .children(frame.map(|path| {
                    div()
                        .w(u(card_w))
                        .h(u(card_w * 9. / 16.))
                        .rounded(u(14.))
                        .border_2()
                        .border_color(rgb(TEXT))
                        .overflow_hidden()
                        .child(img(path).size_full().rounded(u(12.)).object_fit(ObjectFit::Cover))
                }))
                .child(div().text_size(u(34.)).text_color(rgb(TEXT)).child(clock(at)))
        });

        // A and B answer a pop-up first (see `Home::player_nav`).
        let mut items: Vec<(&[Button], &str)> = if self.scrub.is_some() {
            vec![(&[Button::A][..], "go there"), (&[Button::B], "cancel")]
        } else if self.skip_up() {
            vec![(&[Button::A][..], "skip opening"), (&[Button::B], "dismiss")]
        } else if self.next_up() {
            vec![(&[Button::A][..], "next episode"), (&[Button::B], "dismiss")]
        } else {
            vec![(&[Button::A][..], "pause")]
        };
        items.extend([(&[Button::LeftRight][..], "scrub"), (&[Button::UpDown], "chapters"), (&[Button::X], "audio and subtitles")]);
        let hint = icons::hints(items, u(22.), rgb(SUBTEXT));
        let remaining = (length - shown).max(0.);
        // When it ends if played from here without stopping.
        let ends = (length > 0.).then(|| format!("Ends at {}", wall_clock(length - self.position)));
        let paused = self.pause_sign.value_at(now);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Shade top and bottom so the controls read over any picture.
            .child(div().absolute().top_0().left_0().w_full().h(u(260.)).bg(linear_gradient(
                180.,
                linear_color_stop(hsla(0., 0., 0., 0.75), 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(div().absolute().bottom_0().left_0().w_full().h(u(440.)).bg(linear_gradient(
                0.,
                linear_color_stop(hsla(0., 0., 0., 0.88), 0.),
                linear_color_stop(clear, 1.),
            )))
            .child(
                div()
                    .absolute()
                    .top(u(56.))
                    .left(u(120.))
                    .flex()
                    .flex_col()
                    .child(div().text_size(u(60.)).text_color(rgb(TEXT)).child(self.media.title.clone()))
                    .child(div().text_size(u(28.)).text_color(rgb(SUBTEXT)).child(self.media.line.clone())),
            )
            .children((paused > 0.).then(|| {
                // Two outlined bars: a pause sign that is mostly black.
                let bar = || div().w(u(34.)).h(u(120.)).rounded(u(10.)).border_4().border_color(rgb(TEXT));
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().opacity(paused).child(
                    div().flex().gap(u(30.)).child(bar()).child(bar()),
                )
            }))
            .children(self.note.as_ref().map(|note| {
                let shown = note.shown.value_at(now);
                div()
                    .absolute()
                    .top(u(64.))
                    .right(u(120. - 24. * (1. - shown)))
                    .opacity(shown)
                    .text_size(u(30.))
                    .text_color(rgb(TEXT))
                    .child(note.text.clone())
            }))
            .child(
                div()
                    .absolute()
                    .bottom(u(70.))
                    .left(u(120.))
                    .w(u(bar_width))
                    .flex()
                    .flex_col()
                    .gap(u(18.))
                    .child(div().relative().w_full().h(u(0.)).children(preview))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_end()
                            .text_size(u(30.))
                            .text_color(rgb(TEXT))
                            .child(div().w(u(300.)).child(clock(shown)))
                            .child(div().text_color(rgb(SUBTEXT)).child(chapter.unwrap_or_default()))
                            .child(div().w(u(300.)).flex().justify_end().child(format!("−{}", clock(remaining)))),
                    )
                    .child(bar)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .justify_center()
                            .pt(u(4.))
                            .child(hint)
                            .children(ends.map(|ends| {
                                div().absolute().top(u(4.)).right_0().text_size(u(24.)).text_color(rgb(SUBTEXT)).child(ends)
                            })),
                    ),
            )
            .into_any_element()
    }

    /// "Skip opening", bottom right, `lift` above its resting place, at
    /// `fade` of its own opacity.
    fn skip_pill(&self, k: f32, lift: f32, fade: f32, now: Instant) -> Option<AnyElement> {
        let pop = self.skip.as_ref()?.pop.value_at(now);
        let u = |x: f32| px(x * k);
        Some(
            div()
                .absolute()
                .right(u(120.))
                .bottom(u(90. + lift - POP_RISE * (1. - pop)))
                .opacity(pop * fade)
                .flex()
                .items_center()
                .gap(u(18.))
                .pl(u(30.))
                .pr(u(14.))
                .py(u(10.))
                .rounded_full()
                .border_2()
                .border_color(rgb(TEXT))
                .bg(hsla(0., 0., 0., 0.6))
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).child("Skip opening"))
                .child(button("A", k))
                .into_any_element(),
        )
    }

    /// The next episode: its picture with the countdown ring, its name.
    fn next_card(&self, k: f32, lift: f32, fade: f32, now: Instant) -> Option<AnyElement> {
        let card = self.next.as_ref()?;
        let pop = card.pop.value_at(now);
        let next = self.up_next.as_ref()?;
        let u = |x: f32| px(x * k);
        let width = 420.;
        let seconds = card.left.max(0.).ceil() as u64;
        let code = next.code();
        let name = match (code.is_empty(), next.name.is_empty()) {
            (false, false) => format!("Next: {code}  ·  {}", next.name),
            (false, true) => format!("Next: {code}"),
            _ => format!("Next: {}", next.name),
        };
        let picture = div()
            .relative()
            .w(u(width))
            .h(u(width * 9. / 16.))
            .rounded(u(14.))
            .border_2()
            .border_color(rgb(TEXT))
            .overflow_hidden()
            .bg(hsla(0., 0., 0., 1.))
            .children(next.still.clone().map(|still| img(still).size_full().rounded(u(12.)).object_fit(ObjectFit::Cover)))
            // Darken the picture under the ring so the count reads.
            .child(div().absolute().top_0().left_0().size_full().bg(hsla(0., 0., 0., 0.35)))
            .child(
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                    div()
                        .relative()
                        .size(u(96.))
                        .child(ring(96., (card.left.max(0.) / COUNTDOWN) as f32, k))
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(u(40.))
                                .text_color(rgb(TEXT))
                                .child(seconds.to_string()),
                        ),
                ),
            );
        Some(
            div()
                .absolute()
                .right(u(120.))
                .bottom(u(90. + lift - POP_RISE * (1. - pop)))
                .opacity(pop * fade)
                .w(u(width + 32.))
                .p(u(16.))
                .flex()
                .flex_col()
                .gap(u(12.))
                .rounded(u(22.))
                .border_2()
                .border_color(rgb(OVERLAY))
                .bg(hsla(0., 0., 0., 0.85))
                .child(picture)
                .child(div().text_size(u(30.)).text_color(rgb(TEXT)).line_clamp(2).child(name))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(10.))
                        .text_size(u(24.))
                        .text_color(rgb(SUBTEXT))
                        .child(button("A", k))
                        .child("Play now")
                        .child(div().w(u(18.)))
                        .child(button("B", k))
                        .child("Dismiss"),
                )
                .into_any_element(),
        )
    }

    /// "Starting" (or, after B, "Stopping") with the title, on black over
    /// everything: the home screen behind, and mpv's window while it is
    /// still empty.
    fn start_card(&self, k: f32, now: Instant) -> Option<AnyElement> {
        let start = self.start.as_ref()?;
        let shown = start.card.value_at(now);
        if shown <= 0. {
            return None;
        }
        let u = |x: f32| px(x * k);
        let spun = now.saturating_duration_since(start.since).as_secs_f32() / SPIN.as_secs_f32();
        // The bright part runs round and breathes a little as it goes.
        let share = 0.22 + 0.08 * (spun * std::f32::consts::TAU).sin();
        let verb = if start.cancelled { "Stopping" } else { "Starting" };
        let hint = (!start.cancelled).then(|| {
            div()
                .absolute()
                .bottom(u(70.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(10.))
                        .text_size(u(24.))
                        .text_color(rgb(SUBTEXT))
                        .child(button("B", k))
                        .child("Cancel"),
                )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(shown)
                .bg(hsla(0., 0., 0., 1.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(u(18.))
                        // The words settle into place as the card comes in.
                        .pt(u(POP_RISE * (1. - shown)))
                        .child(arc_ring(84., 6., spun.fract(), share, LAVENDER, k))
                        .child(div().h(u(22.)))
                        .child(
                            div()
                                .max_w(u(1500.))
                                .text_center()
                                .line_clamp(2)
                                .text_size(u(60.))
                                .text_color(rgb(TEXT))
                                .child(format!("{verb} {}…", self.media.title)),
                        )
                        .children((!self.media.line.is_empty()).then(|| {
                            div()
                                .max_w(u(1500.))
                                .text_center()
                                .text_size(u(30.))
                                .text_color(rgb(SUBTEXT))
                                .child(self.media.line.clone())
                        })),
                )
                .children(hint)
                .into_any_element(),
        )
    }

    /// The audio and subtitle panel on the right.
    fn tracks_panel(&self, k: f32, now: Instant) -> Option<AnyElement> {
        let panel = self.panel.as_ref().or(self.closed_panel.as_ref())?;
        let alpha = self.panel_shown.value_at(now);
        if alpha <= 0. {
            return None;
        }
        let u = |x: f32| px(x * k);
        // At most this many rows show; the list scrolls to keep the focus in view.
        let fits = 9;
        let column = |index: usize, heading: &str| {
            let rows = self.column(index);
            let count = rows.len();
            let focus = panel.row[index].min(rows.len().saturating_sub(1));
            let first = focus.saturating_sub(fits - 1).min(rows.len().saturating_sub(fits));
            div()
                .flex()
                .flex_col()
                .gap(u(8.))
                .w(u(460.))
                .child(div().text_size(u(28.)).text_color(rgb(SUBTEXT)).pb(u(10.)).child(heading.to_string()))
                .children(rows.into_iter().enumerate().skip(first).take(fits).map(|(row, track)| {
                    let selected = match track {
                        Some(track) => track.selected,
                        None => !self.tracks.iter().any(|track| !track.audio && track.selected),
                    };
                    let focused = panel.ring.value_at((index, row), now);
                    let label = track.map(track_label).unwrap_or_else(|| "Off".into());
                    div()
                        .flex()
                        .items_center()
                        .gap(u(12.))
                        .px(u(16.))
                        .py(u(8.))
                        .rounded(u(12.))
                        .border_2()
                        .border_color(gpui::Hsla::from(rgb(LAVENDER)).opacity(focused))
                        .child(
                            div()
                                .w(u(24.))
                                .text_size(u(26.))
                                .text_color(rgb(GREEN))
                                .child(if selected { "✓" } else { "" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .text_size(u(28.))
                                .text_color(if selected { rgb(TEXT).into() } else { mix(SUBTEXT, TEXT, focused) })
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(label),
                        )
                }))
                .children((count > first + fits).then(|| {
                    div().px(u(52.)).text_size(u(24.)).text_color(rgb(OVERLAY)).child("…")
                }))
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .opacity(alpha)
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(hsla(0., 0., 0., 0.), 0.),
                    linear_color_stop(hsla(0., 0., 0., 0.9), 0.45),
                ))
                .child(
                    div()
                        .absolute()
                        .top(u(140.))
                        // Slides in a little from the right as it fades in.
                        .right(u(120. - 40. * (1. - alpha)))
                        .flex()
                        .flex_col()
                        .gap(u(40.))
                        .child(div().flex().gap(u(40.)).child(column(0, "Audio")).child(column(1, "Subtitles")))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(u(10.))
                                .text_size(u(24.))
                                .text_color(rgb(SUBTEXT))
                                .child(button("A", k))
                                .child("Choose")
                                .child(div().w(u(18.)))
                                .child(button("B", k))
                                .child("Close"),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.pictures.update(cx, |pictures, cx| pictures.trim(window, cx));
        self.tick();
        let now = Instant::now();
        let k = f32::from(window.viewport_size().width) / 1920.;
        let mut root = div().image_cache(self.pictures.clone()).size_full().relative().font_family("Patrick Hand");
        if let Some(frame) = self.demo.as_ref().and_then(|demo| demo.frame.clone()) {
            root = root.child(img(frame).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover));
        }
        // Frames only while something on screen moves; the timer in `new`
        // covers the clock and the rest. Nothing is drawn while behind,
        // except the "Starting" card, which comes before mpv is in front.
        let front = self.front.value_at(now);
        let card = self.start_card(k, now);
        if self.front.moving_at(now) || (front > 0. && self.moving(now)) || card.is_some() {
            window.request_animation_frame();
        }
        if front <= 0. {
            return root.children(card);
        }

        let mut layer = div().absolute().top_0().left_0().size_full().opacity(front);
        let alpha = self.controls.value_at(now);
        if alpha > 0. {
            layer = layer.child(div().absolute().top_0().left_0().size_full().opacity(alpha).child(self.controls(k, now)));
        }
        // The pop-ups rise above the timeline while it shows, and make way
        // for the tracks panel.
        let lift = 170. * alpha;
        let fade = 1. - self.panel_shown.value_at(now);
        layer = layer.children(self.skip_pill(k, lift, fade, now)).children(self.next_card(k, lift, fade, now));
        root.child(layer.children(self.tracks_panel(k, now))).children(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_first_frame_shows_the_resume_point() {
        // 10 minutes into a 40 minute episode, before mpv has said anything.
        let (resume, progress) = (600., Some(0.25));
        let length = length(0., resume, progress);
        assert!((length - 2400.).abs() < 0.5, "{length}");
        let now = Instant::now();
        let timeline = Timeline::new(resume);
        let (played, knob) = timeline.at(now);
        assert_eq!((played, knob), (600., 600.));
        assert!((played / length - 0.25).abs() < 1e-3, "not at 0, at a quarter");
        assert!(!timeline.moving_at(now), "nothing glides in from 0");
    }

    #[test]
    fn mpv_saying_where_it_started_moves_nothing() {
        let start = Instant::now();
        let mut timeline = Timeline::new(600.);
        // mpv's first report: the same spot, and the real length.
        timeline.update(600.2, None, start);
        assert!(!timeline.moving_at(start));
        assert!((timeline.at(start).0 - 600.2).abs() < 1e-3);
        assert_eq!(length(1500., 600., Some(0.25)), 1500.);
        // Nothing known: the bar sits at its start, not somewhere made up.
        assert_eq!(length(0., 0., None), 0.);
    }

    #[test]
    fn playing_on_follows_without_a_glide() {
        let start = Instant::now();
        let mut timeline = Timeline::new(300.);
        for step in 1..=8 {
            let now = start + ms(250 * step);
            let at = 300. + 0.25 * step as f64;
            timeline.update(at, None, now);
            assert!((timeline.at(now).0 - at).abs() < 1e-3);
            assert!(!timeline.moving_at(now));
        }
    }

    #[test]
    fn a_seek_glides_there() {
        let start = Instant::now();
        let mut timeline = Timeline::new(300.);
        timeline.update(760., None, start);
        assert_eq!(timeline.at(start).0, 300., "starts where it was");
        assert!(timeline.moving_at(start));
        let mut last = 300.;
        for step in 1..=44 {
            let now = start + ms(5 * step);
            let (played, knob) = timeline.at(now);
            assert!(played >= last - 1e-3 && played <= 760. + 1e-3, "{played} at {} ms", 5 * step);
            assert!((played - knob).abs() < 1e-3, "the knob goes with the bar");
            last = played;
        }
        let middle = timeline.at(start + motion::SLIDE / 2).0;
        assert!(middle > 300. && middle < 760., "{middle}: between, not jumped");
        let end = start + motion::SLIDE;
        assert!((timeline.at(end).0 - 760.).abs() < 1e-3);
        assert!(!timeline.moving_at(end));
        // Back a chapter: glides back too.
        timeline.update(185., None, end);
        assert_eq!(timeline.at(end).0 as f32, 760.);
        assert!(timeline.moving_at(end + ms(1)));
    }

    #[test]
    fn a_second_seek_mid_glide_carries_on_from_where_the_bar_is() {
        let start = Instant::now();
        let mut timeline = Timeline::new(100.);
        timeline.update(700., None, start);
        let then = start + ms(60);
        let there = timeline.at(then).0;
        timeline.update(1000., None, then);
        assert!((timeline.at(then).0 - there).abs() < 1e-3, "no jump back to the start");
        assert!((timeline.at(then + motion::SLIDE).0 - 1000.).abs() < 1e-3);
        // Playback reports arriving mid-glide retarget it smoothly too.
        let mid = then + ms(50);
        let there = timeline.at(mid).0;
        timeline.update(1000.25, None, mid);
        assert!((timeline.at(mid).0 - there).abs() < 1e-3);
    }

    #[test]
    fn a_seek_after_playback_nudged_a_glide_still_glides_in_full() {
        let start = Instant::now();
        let mut timeline = Timeline::new(100.);
        timeline.update(700., None, start);
        // A playback report just before the glide lands.
        let late = start + motion::SLIDE - ms(10);
        timeline.update(700.25, None, late);
        assert!(!timeline.moving_at(start + motion::SLIDE), "the glide lands on time");
        let seek = start + ms(1000);
        timeline.update(185., None, seek);
        assert!(timeline.moving_at(seek + motion::SLIDE - ms(1)), "the next seek takes its full time");
        assert!((timeline.at(seek + motion::SLIDE).0 - 185.).abs() < 1e-3);
    }

    #[test]
    fn the_knob_glides_with_a_scrub_and_back_when_it_is_cancelled() {
        let start = Instant::now();
        let mut timeline = Timeline::new(300.);
        timeline.update(300., Some(330.), start);
        assert!(timeline.moving_at(start));
        let (played, knob) = timeline.at(start + ms(100));
        assert_eq!(played, 300., "the played part stays put while scrubbing");
        assert!(knob > 300. && knob < 330.);
        let landed = start + motion::SLIDE;
        assert!((timeline.at(landed).1 - 330.).abs() < 1e-3);
        // B: back to where it plays.
        timeline.update(300., None, landed);
        let back = timeline.at(landed + ms(60)).1;
        assert!(back > 300. && back < 330.);
        assert!((timeline.at(landed + motion::SLIDE).1 - 300.).abs() < 1e-3);
    }

    #[test]
    fn a_stale_report_right_after_a_seek_is_ignored() {
        let at = Instant::now();
        let seek = Some((760., at));
        assert!(stale(seek, 312.4, at + ms(40)), "mpv still saying where it was");
        assert!(!stale(seek, 760.1, at + ms(40)), "mpv there already");
        assert!(!stale(seek, 312.4, at + SEEK_GRACE), "long after, it is believed");
        assert!(!stale(None, 312.4, at));
    }

    #[test]
    fn the_starting_card_is_up_at_once_and_goes_when_mpv_plays() {
        let at = Instant::now();
        let mut start = Start::new(at);
        assert!(start.waiting());
        assert!(start.card.up(), "answers the press straight away");
        assert!(start.card.value_at(at + motion::ENTER) >= 1.);
        // Slow to start: still covered after a long wait.
        start.tick(at + Duration::from_secs(5));
        assert!(start.card.up());
        let played = at + Duration::from_secs(6);
        start.played(played);
        assert!(!start.waiting());
        assert!(!start.done_at(played), "fades away rather than vanishing");
        assert!(start.done_at(played + motion::LEAVE));
    }

    #[test]
    fn a_video_that_never_reports_is_not_covered_for_ever() {
        let at = Instant::now();
        let mut start = Start::new(at);
        start.tick(at + START_CARD_FOR);
        assert!(!start.card.up());
        // Still starting as far as presses go, until mpv reports or exits.
        assert!(start.waiting() && !start.done_at(at + START_CARD_FOR * 2));
    }

    #[test]
    fn only_b_does_anything_while_a_video_starts() {
        let mut start = Start::new(Instant::now());
        for nav in [Nav::Select, Nav::Left, Nav::Up, Nav::Secondary, Nav::Details, Nav::Search] {
            assert_eq!(start_press(&start, nav), StartPress::Ignore, "{nav:?}");
        }
        assert_eq!(start_press(&start, Nav::Back), StartPress::Cancel);
        // Once is enough: more B presses while it stops do nothing.
        start.cancelled = true;
        assert_eq!(start_press(&start, Nav::Back), StartPress::Ignore);
    }

    #[test]
    fn chapter_names() {
        for name in ["Opening", "OP", "op 2", "OP2", "Intro", "Opening Credits", "Opening: Blue Bird"] {
            assert!(is_opening(name), "{name}");
        }
        for name in ["Operation", "Introduction to cells", "Part A", "Prologue", ""] {
            assert!(!is_opening(name), "{name}");
        }
        for name in ["Ending", "ED", "ed1", "Credits", "End Credits", "Outro"] {
            assert!(is_ending(name), "{name}");
        }
        for name in ["Edward", "Endgame", "Preview"] {
            assert!(!is_ending(name), "{name}");
        }
    }

    #[test]
    fn track_labels() {
        let track = |audio, lang: Option<&str>, title: Option<&str>, channels, forced| Track {
            id: 3,
            audio,
            title: title.map(String::from),
            lang: lang.map(String::from),
            channels,
            forced,
            selected: false,
        };
        assert_eq!(track_label(&track(true, Some("eng"), None, Some(6), false)), "English  ·  5.1");
        assert_eq!(track_label(&track(true, Some("jpn"), Some("Stereo"), Some(2), false)), "Japanese  ·  Stereo");
        assert_eq!(track_label(&track(false, Some("spa"), Some("Latin America"), None, false)), "Spanish  ·  Latin America");
        assert_eq!(track_label(&track(false, Some("eng"), Some("English [Forced]"), None, true)), "English [Forced]");
        assert_eq!(track_label(&track(false, Some("und"), None, None, false)), "Track 3");
        assert_eq!(track_label(&track(false, Some("tlh"), None, None, false)), "TLH");
    }
}
