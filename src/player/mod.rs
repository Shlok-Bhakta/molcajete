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
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Context, Entity, ObjectFit, PathBuilder, Window, canvas, div, hsla, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb,
};
use serde_json::json;

use crate::{
    choices::Pick,
    icons::{self, Button},
    input::Nav,
    jellyfin::{Episode, Media, Track},
    motion::{self, Highlight, Presence, Tween, mix},
    pictures::Pictures,
};

pub mod comfort;
mod labels;
mod mouse;
mod names;
mod start;
mod tracks;
mod view;

use labels::track_labels;
pub use mouse::Pointed;
pub use names::{is_ending, is_opening, language_codes, language_name};
pub use start::{Start, StartPress, start_press};
pub use tracks::Chosen;
use comfort::Next;
use start::SPIN;
#[cfg(test)]
use start::START_CARD_FOR;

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
/// Where mpv puts the lowest line of its subtitles while the controls are
/// up, in hundredths of the screen (100 is where they usually are). Just
/// clear of the times over the bar and no further: a disc's own subtitles
/// start inside a wide film's picture, and more than this put them under the
/// pause sign.
const SUBTITLES_UP: f64 = 82.;
/// A stream that has run dry for this long gets a spinner: less is a hitch,
/// or a seek.
const DRY_AFTER: Duration = Duration::from_millis(500);
/// ...and after this long, words.
const DRY_LONG: Duration = Duration::from_secs(8);
/// A scrub is applied when the stick has been still this long.
pub const SCRUB_SETTLE: Duration = Duration::from_millis(900);
/// A pressed this soon after a scrub was applied by itself was still meant
/// for "go there", which it did: it does not pause.
const SCRUB_LATE: Duration = Duration::from_millis(700);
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

/// Where the credits start, in a video `duration` long with `chapters`:
/// the first ending chapter in the second half, else 30 s before the end.
/// The next episode card comes up there, and a video stopped past it is
/// watched (jellyfin/playback/reader.rs).
pub(crate) fn credits_start(chapters: &[(f64, String)], duration: f64) -> Option<f64> {
    if duration <= 0. {
        return None;
    }
    chapters
        .iter()
        .skip(1)
        .find(|(start, name)| *start >= duration * 0.5 && is_ending(name))
        .map(|(start, _)| *start)
        .or_else(|| (duration > CREDITS_FALLBACK * 3.).then_some(duration - CREDITS_FALLBACK))
}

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
    /// It was skipped by itself: only a word that it was.
    done: bool,
}

/// Where the subtitles are: where they always are, over the controls, or
/// not shown.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Subtitles {
    Down,
    Up,
    Away,
}

/// The audio and subtitle panel while it is open.
struct Panel {
    /// 0 is audio, 1 is subtitles.
    column: usize,
    /// The row in each: its tracks, then the rows of comfort.rs.
    row: [usize; 2],
    /// The first of its tracks that shows, in each.
    first: [usize; 2],
    /// Left and right move the subtitles in time: A was pressed on that row.
    timing: bool,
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
    /// When a scrub was last applied without a press.
    pub settled_at: Option<Instant>,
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
    /// Where mpv was last told to have its subtitles; `None` until this
    /// video has said anything.
    subtitles: Option<Subtitles>,
    pause_sign: Presence,
    /// Since when the stream has had nothing more to play, and the spinner
    /// for it.
    dry: Option<Instant>,
    waiting: Presence,
    scrubbing: Presence,
    /// False while mpv is not in front (the home screen is, say): the
    /// controls are an overlay above every window, so they hide then.
    pub in_front: bool,
    /// It plays on in the corner of the screen (home/small_video.rs): the
    /// next episode starts there as it does in front.
    pub small: bool,
    /// Quick settings are open over it: its card waits, as it cannot be seen.
    pub covered: bool,
    /// Y puts it there: the session can.
    pub shrinks: bool,
    /// Whether the window takes the pointer; None before it is first drawn.
    points: Option<bool>,
    mouse: mouse::Mouse,
    /// Since when the controls have been behind something else, as last
    /// seen by `tick`.
    behind_since: Option<Instant>,
    /// The file's audio and subtitle tracks, from mpv.
    pub(crate) tracks: Vec<Track>,
    /// What each of the tracks is called, in their order.
    labels: Vec<String>,
    panel: Option<Panel>,
    /// The panel as it was when closed, while it fades out.
    closed_panel: Option<Panel>,
    panel_shown: Presence,
    skip: Option<Skip>,
    /// Openings whose "Skip opening" has been used, dismissed or has timed
    /// out; it does not come back for them.
    skip_done: Vec<usize>,
    /// Where one that skips itself ends, until the seek there is sent.
    skip_to: Option<f64>,
    /// The episode after this one, once Jellyfin has said.
    pub up_next: Option<Episode>,
    /// What happens when this one ends, with the sleep timer to end with it
    /// (home/sleep.rs): the next episode is not offered then.
    pub then: Option<&'static str>,
    /// Nobody has pressed anything for hours: the next episode does not
    /// start by itself, its card asks whether anyone is there.
    pub unattended: bool,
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
            settled_at: None,
            scrub_hold: None,
            preview: None,
            last_scrub: position,
            last_input: Instant::now(),
            note: None,
            timeline: Timeline::new(position),
            seeking: None,
            front: panel(),
            controls: panel(),
            subtitles: None,
            pause_sign: quick(),
            dry: None,
            waiting: quick(),
            scrubbing: quick(),
            // Shown once mpv takes the focus; until then the home screen is
            // still in front.
            in_front: false,
            small: false,
            covered: false,
            shrinks: false,
            points: None,
            mouse: Default::default(),
            behind_since: None,
            tracks: Vec::new(),
            labels: Vec::new(),
            panel: None,
            closed_panel: None,
            panel_shown: panel(),
            skip: None,
            skip_done: Vec::new(),
            skip_to: None,
            up_next: None,
            unattended: false,
            then: None,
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

    /// mpv has begun to open the video.
    pub fn opening(&mut self) {
        if let Some(start) = &mut self.start {
            start.opening();
        }
    }

    /// The picture stands still for want of more video, or plays on.
    pub fn stalled(&mut self, stalled: bool) {
        self.dry = stalled.then(Instant::now);
    }

    /// True from the press that started the video until mpv first reports.
    pub fn starting(&self) -> bool {
        self.start.as_ref().is_some_and(Start::waiting)
    }

    /// Whether its first picture has only just come.
    pub fn just_started(&self) -> bool {
        self.start.as_ref().is_some_and(|start| start.just_played(Instant::now()))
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
    pub fn wants_ticks(&self) -> bool {
        let shown = self.controls.up()
            || self.note.is_some()
            || self.skip.is_some()
            || self.next.is_some()
            || self.panel.is_some()
            || self.closed_panel.is_some()
            || self.dry.is_some()
            || self.waiting.up();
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
    /// "Starting" card goes, and mpv is in front (a new one took the focus
    /// when its window opened; the spare's minimized window is brought
    /// forward on this report, home/events.rs), whatever the window watcher
    /// has heard from the compositor yet.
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

    /// Whether something said now (`say`, with `show`) would be seen: the
    /// tracks panel keeps the controls, and so the message, hidden, and the
    /// card shown while the video starts covers them.
    pub fn sayings_seen(&self) -> bool {
        self.panel.is_none() && !self.card_up()
    }

    /// Whether the "Starting" card is on screen, over everything (the home
    /// screen too).
    pub fn card_up(&self) -> bool {
        self.start.as_ref().is_some_and(|start| !start.card.gone_at(Instant::now()))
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
        self.scrub_to(direction * step)
    }

    /// LB and RB: a minute at a time.
    pub fn scrub_minute(&mut self, on: bool) -> f64 {
        self.scrub_hold = None;
        self.scrub_to(if on { 60. } else { -60. })
    }

    fn scrub_to(&mut self, by: f64) -> f64 {
        let from = self.scrub.unwrap_or(self.position);
        let limit = if self.length() > 0. { (self.length() - 1.).max(0.) } else { f64::MAX };
        let to = (from + by).clamp(0., limit);
        self.scrub = Some(to);
        self.last_scrub = to;
        self.scrubbed_at = Instant::now();
        to
    }

    /// Whether A pressed now was meant for a scrub that has just been
    /// applied by itself.
    pub fn late_for_scrub(&mut self) -> bool {
        self.settled_at.take().is_some_and(|at| at.elapsed() < SCRUB_LATE)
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
        credits_start(&self.media.chapters, self.duration)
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
        if in_front || self.small {
            self.behind_since = None;
        } else {
            self.behind_since.get_or_insert_with(Instant::now);
        }
        self.front.set_at(in_front, now);
        self.controls.set_at(self.visible() && self.panel.is_none(), now);
        if let Some(subtitles) = self.subtitles_to_move() {
            crate::jellyfin::player_command(json!(["set_property", "sub-visibility", subtitles != Subtitles::Away]));
            if subtitles != Subtitles::Away {
                crate::jellyfin::player_command(json!(["set_property", "sub-pos", if subtitles == Subtitles::Up { SUBTITLES_UP } else { 100. }]));
            }
        }
        self.pause_sign.set_at(self.paused, now);
        let dry = !self.paused && self.dry.is_some_and(|since| now.saturating_duration_since(since) >= DRY_AFTER);
        self.waiting.set_at(dry, now);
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
        let playing = !self.paused && !self.starting() && self.scrub.is_none() && self.panel.is_none();
        match &mut self.skip {
            None => {
                if let Some(index) = opening
                    && !self.skip_done.contains(&index)
                {
                    let done = comfort::skips_openings();
                    if done && playing {
                        self.skip_done.push(index);
                        self.skip_to = self.media.chapters.get(index + 1).map(|(start, _)| *start);
                    }
                    if !done || playing {
                        self.skip = Some(Skip { index, since: now, pop: pop(), done });
                    }
                }
            }
            Some(skip) if skip.done && skip.pop.up() => {
                if skip.since.elapsed() >= NOTE_FOR {
                    skip.pop.hide_at(now);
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
            && self.then.is_none()
            && !self.next_dismissed
            && self.credits_start().is_some_and(|at| self.position >= at);
        // The countdown waits while the home screen is in front, so the
        // next episode never jumps in front of it.
        let counting = comfort::next() == Next::Soon && (in_front || self.small) && !self.held();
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

    /// Where the subtitles go now, when that is not where they are: above
    /// the controls while those are up (they were drawn over each other),
    /// away while a preview frame and its time are there instead, and back
    /// down after. Nothing until mpv is playing, which it has to be to hear
    /// it.
    fn subtitles_to_move(&mut self) -> Option<Subtitles> {
        let to = match self.controls.up() && self.front.up() {
            true if self.scrub.is_some() => Subtitles::Away,
            true => Subtitles::Up,
            false => Subtitles::Down,
        };
        if self.demo.is_some() || self.starting() || self.subtitles == Some(to) {
            return None;
        }
        self.subtitles = Some(to);
        Some(to)
    }

    /// True while anything on screen is still moving, so another frame is
    /// wanted straight away.
    fn moving(&self, now: Instant) -> bool {
        let counting = self.next.as_ref().is_some_and(|card| card.pop.up())
            && comfort::next() == Next::Soon
            && (self.in_front || self.demo.is_some())
            && !self.held();
        self.front.moving_at(now)
            || self.controls.moving_at(now)
            || self.pause_sign.moving_at(now)
            || self.waiting.up()
            || self.waiting.moving_at(now)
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
        self.skip.as_ref().is_some_and(|skip| skip.pop.up() && !skip.done)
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

    /// Where an opening that skips itself ends, once, as it starts.
    pub fn skip_due(&mut self) -> Option<f64> {
        self.skip_to.take()
    }

    /// Takes the next episode card away. With `play`, returns the episode
    /// to start now.
    pub fn close_next(&mut self, play: bool) -> Option<Media> {
        let card = self.next.as_mut().filter(|card| card.pop.up())?;
        card.pop.hide_at(Instant::now());
        self.next_dismissed = true;
        play.then(|| self.up_next.as_ref().map(|next| next.media.clone())).flatten()
    }

    /// What stops the next episode's countdown, wherever the video is.
    fn held(&self) -> bool {
        self.paused || self.unattended || self.covered || self.scrub.is_some() || self.panel.is_some()
    }

    /// The next episode, once its countdown has run out.
    pub fn next_due(&mut self) -> Option<Media> {
        // The same holds that stop the countdown: a render can reach zero
        // just before the tracks panel opens or a scrub starts.
        let held = self.held() || !(self.in_front || self.small || self.demo.is_some());
        if !held && self.next.as_ref().is_some_and(|card| card.pop.up() && card.left <= 0.) {
            self.close_next(true)
        } else {
            None
        }
    }

    /// What to play when mpv has exited: the next episode, if the file
    /// played to its end, its card was not dismissed, someone is there and
    /// the video was in front until it ended. (mpv closing hands the focus to the home screen
    /// a moment before its exit is heard, so a short while behind counts as
    /// in front.)
    pub fn next_after_end(&self, finished: bool) -> Option<Media> {
        let watching = self.behind_since.is_none_or(|since| since.elapsed() < Duration::from_secs(2));
        (finished && watching && !self.unattended && !self.next_dismissed && comfort::next() != Next::Asked).then(|| self.up_next.as_ref().map(|next| next.media.clone())).flatten()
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
    fn a_quick_start_has_no_words_to_flash() {
        let at = Instant::now();
        let soon = at + Duration::from_millis(150);
        let mut start = Start::new(at);
        start.played(soon);
        assert_eq!(start.words_at(soon + motion::LEAVE * 4), 0., "nor while the card goes");
        // One that takes a moment says what it is starting.
        let start = Start::new(at);
        assert!(start.words_at(at + Duration::from_secs(1)) >= 1.);
    }

    #[test]
    fn a_slow_stream_is_covered_until_it_plays() {
        let at = Instant::now();
        let mut start = Start::new(at);
        start.opening();
        start.tick(at + START_CARD_FOR * 3);
        assert!(start.card.up(), "a black screen otherwise");
        assert!(!start.slow_at(at + Duration::from_secs(3)) && start.slow_at(at + START_CARD_FOR));
        start.cancelled = true;
        assert!(!start.slow_at(at + START_CARD_FOR), "it is on its way out");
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
    fn a_playing_video_does_not_say_what_was_left_at_its_start() {
        use super::names::which;
        assert_eq!(which("S1:E6  ·  The Hero of the Village  ·  11m left"), "S1:E6  ·  The Hero of the Village");
        assert_eq!(which("2016  ·  1h 30m left"), "2016");
        assert_eq!(which("11m left"), "");
        assert_eq!(which("S1:E6  ·  resume at 12:42"), "S1:E6");
        assert_eq!(which("S2:E1  ·  What we left"), "S2:E1  ·  What we left");
    }
}
