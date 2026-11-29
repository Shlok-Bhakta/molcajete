//! Controls drawn over a playing video: title, a timeline with chapter marks,
//! scrubbing with preview frames, pause. They show on any button press and
//! fade away a few seconds later.
//!
//! Some things come up on their own, with the controls hidden: "Skip opening"
//! while an opening chapter plays, a card for the next episode when the
//! credits start. X opens a panel of audio and subtitle tracks.

use std::{
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use gpui::{
    AnyElement, Context, ObjectFit, PathBuilder, Window, canvas, div, hsla, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb,
};
use serde_json::{Value, json};

use crate::{
    input::Nav,
    jellyfin::{Episode, Media, Track},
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
const FADE_IN: f32 = 0.25;
const FADE_OUT: f32 = 0.4;

/// Something that fades in when it appears and out when it is sent away.
struct Pop {
    shown: Instant,
    leaving: Option<Instant>,
}

impl Pop {
    fn new() -> Self {
        Pop { shown: Instant::now(), leaving: None }
    }

    fn up(&self) -> bool {
        self.leaving.is_none()
    }

    fn leave(&mut self) {
        self.leaving.get_or_insert_with(Instant::now);
    }

    fn gone(&self) -> bool {
        self.leaving.is_some_and(|at| at.elapsed().as_secs_f32() >= FADE_OUT)
    }

    fn alpha(&self) -> f32 {
        let fade_in = (self.shown.elapsed().as_secs_f32() / FADE_IN).min(1.);
        match self.leaving {
            Some(at) => fade_in * (1. - at.elapsed().as_secs_f32() / FADE_OUT).max(0.),
            None => fade_in,
        }
    }
}

/// The next episode card while it is up.
struct NextCard {
    pop: Pop,
    /// Seconds until the next episode starts. Counts only while playing.
    left: f64,
    counted: Instant,
}

/// The audio and subtitle panel while it is open.
struct Panel {
    /// 0 is audio, 1 is subtitles.
    column: usize,
    row: [usize; 2],
    opened: Instant,
    touched: Instant,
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
    shown_at: Instant,
    last_input: Instant,
    /// A short message in the corner, such as the subtitle track.
    pub note: Option<(String, Instant)>,
    /// False while mpv is not in front (the home screen is, say): the
    /// controls are an overlay above every window, so they hide then.
    pub in_front: bool,
    /// Since when the controls have been behind something else, as last
    /// seen by `tick`.
    behind_since: Option<Instant>,
    /// The file's audio and subtitle tracks, from mpv.
    pub tracks: Vec<Track>,
    panel: Option<Panel>,
    /// "Skip opening", with the chapter it is for.
    skip: Option<(usize, Pop)>,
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
}

impl PlayerView {
    pub fn new(media: Media, cx: &mut Context<Self>) -> Self {
        // Repaint for fades and the clock even when nothing is reported.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let position = media.resume_ticks as f64 / 10_000_000.;
        PlayerView {
            media,
            position,
            duration: 0.,
            paused: false,
            scrub: None,
            scrubbed_at: Instant::now(),
            scrub_hold: None,
            preview: None,
            shown_at: Instant::now(),
            last_input: Instant::now(),
            note: None,
            // Shown once mpv takes the focus; until then the home screen is
            // still in front.
            in_front: false,
            behind_since: None,
            tracks: Vec::new(),
            panel: None,
            skip: None,
            skip_done: Vec::new(),
            up_next: None,
            next: None,
            next_dismissed: false,
            demo: None,
        }
    }

    pub fn visible(&self) -> bool {
        let limit = if self.paused || self.scrub.is_some() { PAUSED_SHOW_FOR } else { SHOW_FOR };
        self.last_input.elapsed() < limit
    }

    pub fn show(&mut self) {
        if !self.visible() {
            self.shown_at = Instant::now();
        }
        self.last_input = Instant::now();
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
        let limit = if self.duration > 0. { (self.duration - 1.).max(0.) } else { f64::MAX };
        let to = (from + direction * step).clamp(0., limit);
        self.scrub = Some(to);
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
            .or_else(|| (self.duration > CREDITS_FALLBACK * 3.).then(|| self.duration - CREDITS_FALLBACK))
    }

    /// Brings the pop-ups up to date with the position. Called before every
    /// paint and before acting on a press.
    pub fn tick(&mut self) {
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

        // Skip opening: up while an opening chapter plays, for SKIP_FOR.
        let opening = self.chapter_at(self.position).filter(|&index| {
            is_opening(&self.media.chapters[index].1) && index + 1 < self.media.chapters.len()
        });
        match &mut self.skip {
            None => {
                if let Some(index) = opening
                    && !self.skip_done.contains(&index)
                {
                    self.skip = Some((index, Pop::new()));
                }
            }
            Some((index, pop)) if pop.up() => {
                if pop.shown.elapsed() >= SKIP_FOR {
                    self.skip_done.push(*index);
                    pop.leave();
                } else if opening != Some(*index) {
                    pop.leave();
                }
            }
            Some((_, pop)) => {
                if pop.gone() {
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
                    self.next = Some(NextCard { pop: Pop::new(), left: COUNTDOWN, counted: Instant::now() });
                }
            }
            Some(card) if card.pop.up() => {
                if wants {
                    if counting {
                        card.left -= card.counted.elapsed().as_secs_f64();
                    }
                    card.counted = Instant::now();
                } else {
                    card.pop.leave();
                }
            }
            Some(card) => {
                if card.pop.gone() {
                    self.next = None;
                }
            }
        }

        if self.panel.as_ref().is_some_and(|panel| panel.touched.elapsed() >= PANEL_FOR) {
            self.panel = None;
        }
    }

    /// True while "Skip opening" can be pressed.
    pub fn skip_up(&self) -> bool {
        self.skip.as_ref().is_some_and(|(_, pop)| pop.up())
    }

    /// Takes "Skip opening" away; with `skip`, returns where to seek to.
    pub fn close_skip(&mut self, skip: bool) -> Option<f64> {
        let (index, pop) = self.skip.as_mut().filter(|(_, pop)| pop.up())?;
        let index = *index;
        pop.leave();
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
        card.pop.leave();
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
        self.panel = Some(Panel {
            column,
            row: [self.chosen_row(0), self.chosen_row(1)],
            opened: Instant::now(),
            touched: Instant::now(),
        });
        self.scrub = None;
    }

    /// A press while the panel is open. Returns the mpv command that picks a
    /// track, when one was chosen.
    pub fn tracks_nav(&mut self, nav: Nav) -> Option<Value> {
        let lengths = [self.column(0).len(), self.column(1).len()];
        let panel = self.panel.as_mut()?;
        panel.touched = Instant::now();
        match nav {
            Nav::Up => panel.row[panel.column] = panel.row[panel.column].saturating_sub(1),
            Nav::Down => panel.row[panel.column] = (panel.row[panel.column] + 1).min(lengths[panel.column].saturating_sub(1)),
            Nav::Left if lengths[0] > 0 => panel.column = 0,
            Nav::Right if lengths[1] > 0 => panel.column = 1,
            Nav::Back | Nav::Secondary => self.panel = None,
            Nav::Select => {
                let (column, row) = (panel.column, panel.row[panel.column]);
                let chosen = self.column(column).get(row).copied()?.map(|track| track.id);
                let audio = column == 0;
                // Tick it now; mpv's own track list follows a moment later.
                for track in self.tracks.iter_mut().filter(|track| track.audio == audio) {
                    track.selected = Some(track.id) == chosen;
                }
                let property = if audio { "aid" } else { "sid" };
                return match chosen {
                    Some(id) => Some(json!(["set_property", property, id])),
                    None => Some(json!(["set_property", property, "no"])),
                };
            }
            _ => {}
        }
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

fn language(code: &str) -> Option<&'static str> {
    Some(match code.to_lowercase().as_str() {
        "eng" | "en" => "English",
        "jpn" | "ja" => "Japanese",
        "spa" | "es" => "Spanish",
        "fre" | "fra" | "fr" => "French",
        "ger" | "deu" | "de" => "German",
        "ita" | "it" => "Italian",
        "por" | "pt" => "Portuguese",
        "rus" | "ru" => "Russian",
        "chi" | "zho" | "zh" => "Chinese",
        "kor" | "ko" => "Korean",
        "ara" | "ar" => "Arabic",
        "hin" | "hi" => "Hindi",
        "dut" | "nld" | "nl" => "Dutch",
        "swe" | "sv" => "Swedish",
        "nor" | "nob" | "no" => "Norwegian",
        "dan" | "da" => "Danish",
        "fin" | "fi" => "Finnish",
        "pol" | "pl" => "Polish",
        "tur" | "tr" => "Turkish",
        "gre" | "ell" | "el" => "Greek",
        "heb" | "he" => "Hebrew",
        "tha" | "th" => "Thai",
        "vie" | "vi" => "Vietnamese",
        "ind" | "id" => "Indonesian",
        "cze" | "ces" | "cs" => "Czech",
        "hun" | "hu" => "Hungarian",
        "ukr" | "uk" => "Ukrainian",
        _ => return None,
    })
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

/// A ring that empties clockwise from the top as `fraction` goes to 0.
fn ring(diameter: f32, fraction: f32, k: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let stroke = 4. * k;
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let center = (f32::from(bounds.origin.x) + width / 2., f32::from(bounds.origin.y) + height / 2.);
            let radius = width.min(height) / 2. - stroke;
            let arc = |share: f32| {
                let steps = ((96. * share).ceil() as usize).max(2);
                let mut path = PathBuilder::stroke(px(stroke));
                for step in 0..=steps {
                    let angle = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * share * step as f32 / steps as f32;
                    let at = point(px(center.0 + radius * angle.cos()), px(center.1 + radius * angle.sin()));
                    if step == 0 { path.move_to(at) } else { path.line_to(at) }
                }
                path.build()
            };
            if let Ok(path) = arc(1.) {
                window.paint_path(path, rgb(OVERLAY));
            }
            if fraction > 0.
                && let Ok(path) = arc(fraction.min(1.))
            {
                window.paint_path(path, rgb(TEXT));
            }
        },
    )
    .size(px(diameter * k))
}

impl PlayerView {
    /// The opacity of the controls: fade in over 180 ms when shown, out over
    /// 400 ms when the time is up.
    fn controls_alpha(&self) -> f32 {
        if self.panel.is_some() {
            return 0.;
        }
        let limit = if self.paused || self.scrub.is_some() { PAUSED_SHOW_FOR } else { SHOW_FOR };
        let since_input = self.last_input.elapsed();
        if since_input < limit {
            (self.shown_at.elapsed().as_secs_f32() / 0.18).min(1.)
        } else {
            1. - ((since_input - limit).as_secs_f32() / 0.4).min(1.)
        }
    }

    fn controls(&self, k: f32) -> AnyElement {
        let u = |x: f32| px(x * k);
        let black = hsla(0., 0., 0., 1.);
        let clear = hsla(0., 0., 0., 0.);
        let shown = self.scrub.unwrap_or(self.position);
        let fraction = |at: f64| if self.duration > 0. { (at / self.duration).clamp(0., 1.) as f32 } else { 0. };
        let bar_width = 1680.;
        let chapter = self.chapter_at(shown).map(|index| self.media.chapters[index].1.clone()).filter(|name| !name.is_empty());

        // Timeline: track, played part, chapter marks, and the scrub point.
        let mut bar = div()
            .relative()
            .w(u(bar_width))
            .h(u(8.))
            .rounded_full()
            .bg(rgb(OVERLAY))
            .child(div().absolute().left_0().top_0().h_full().w(u(bar_width * fraction(self.position))).rounded_full().bg(rgb(LAVENDER)));
        for (start, _) in self.media.chapters.iter().skip(1) {
            bar = bar.child(div().absolute().top(u(-4.)).left(u(bar_width * fraction(*start) - 1.)).w(u(3.)).h(u(16.)).bg(rgb(TEXT)).rounded_full());
        }
        let knob_x = bar_width * fraction(shown);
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

        // While scrubbing: a preview frame (when Jellyfin has them) and the time.
        let preview = self.scrub.map(|at| {
            let frame = self.preview.as_ref().filter(|(when, _)| (when - at).abs() < 15.).map(|(_, path)| path.clone());
            let card_w = 360.;
            let left = (knob_x - card_w / 2.).clamp(0., bar_width - card_w);
            div()
                .absolute()
                .bottom(u(40.))
                .left(u(left))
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
        let first = if self.scrub.is_some() {
            "A go there  ·  B cancel"
        } else if self.skip_up() {
            "A skip opening  ·  B dismiss"
        } else if self.next_up() {
            "A next episode  ·  B dismiss"
        } else {
            "A pause"
        };
        let hint = div()
            .text_size(u(22.))
            .text_color(rgb(SUBTEXT))
            .child(format!("{first}  ·  ◀ ▶ scrub  ·  ▲ ▼ chapters  ·  X audio and subtitles"));
        let remaining = (self.duration - shown).max(0.);
        // When it ends if played from here without stopping.
        let ends = (self.duration > 0.).then(|| format!("Ends at {}", wall_clock(self.duration - self.position)));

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
            .children(self.paused.then(|| {
                // Two outlined bars: a pause sign that is mostly black.
                let bar = || div().w(u(34.)).h(u(120.)).rounded(u(10.)).border_4().border_color(rgb(TEXT));
                div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                    div().flex().gap(u(30.)).child(bar()).child(bar()),
                )
            }))
            .children(self.note.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(3)).map(|(note, _)| {
                div().absolute().top(u(64.)).right(u(120.)).text_size(u(30.)).text_color(rgb(TEXT)).child(note.clone())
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

    /// "Skip opening", bottom right, `lift` above its resting place.
    fn skip_pill(&self, k: f32, lift: f32) -> Option<AnyElement> {
        let (_, pop) = self.skip.as_ref()?;
        let u = |x: f32| px(x * k);
        Some(
            div()
                .absolute()
                .right(u(120.))
                .bottom(u(90. + lift))
                .opacity(pop.alpha())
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
    fn next_card(&self, k: f32, lift: f32) -> Option<AnyElement> {
        let card = self.next.as_ref()?;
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
                .bottom(u(90. + lift))
                .opacity(card.pop.alpha())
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

    /// The audio and subtitle panel on the right.
    fn tracks_panel(&self, k: f32) -> Option<AnyElement> {
        let panel = self.panel.as_ref()?;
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
                    let focused = panel.column == index && row == focus;
                    let label = track.map(track_label).unwrap_or_else(|| "Off".into());
                    div()
                        .flex()
                        .items_center()
                        .gap(u(12.))
                        .px(u(16.))
                        .py(u(8.))
                        .rounded(u(12.))
                        .border_2()
                        .border_color(if focused { rgb(LAVENDER).into() } else { hsla(0., 0., 0., 0.) })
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
                                .text_color(rgb(if selected || focused { TEXT } else { SUBTEXT }))
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(label),
                        )
                }))
                .children((count > first + fits).then(|| {
                    div().px(u(52.)).text_size(u(24.)).text_color(rgb(OVERLAY)).child("…")
                }))
        };
        let alpha = (panel.opened.elapsed().as_secs_f32() / 0.18).min(1.);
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
                        .right(u(120.))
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
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.tick();
        let k = f32::from(window.viewport_size().width) / 1920.;
        let mut root = div().size_full().relative().font_family("Patrick Hand");
        if let Some(frame) = self.demo.as_ref().and_then(|demo| demo.frame.clone()) {
            root = root.child(img(frame).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover));
        }
        if !self.in_front && self.demo.is_none() {
            return root;
        }

        let alpha = self.controls_alpha();
        let fading = |pop: &Pop| pop.alpha() < 1. || pop.leaving.is_some();
        if (alpha < 1. && alpha > 0.)
            || self.skip.as_ref().is_some_and(|(_, pop)| fading(pop))
            || self.next.as_ref().is_some_and(|card| fading(&card.pop))
            || self.panel.as_ref().is_some_and(|panel| panel.opened.elapsed().as_secs_f32() < 0.18)
        {
            window.request_animation_frame();
        }
        if alpha > 0. {
            root = root.child(div().absolute().top_0().left_0().size_full().opacity(alpha).child(self.controls(k)));
        }
        // The pop-ups rise above the timeline while it shows.
        let lift = 170. * alpha.max(0.);
        if self.panel.is_none() {
            root = root.children(self.skip_pill(k, lift)).children(self.next_card(k, lift));
        }
        root.children(self.tracks_panel(k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
