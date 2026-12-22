//! Rest for the panel while something other than the shelves is up: Big
//! Picture, a page of the browser, the desktop, a paused video, a page of
//! the home screen's own. The shelves look after themselves (idle.rs) for
//! an hour, then go black too; the rest would sit there all night, as
//! bright as ever. With nobody at a
//! controller, a keyboard or a mouse for a while and nothing playing, the
//! screen dims, and later goes black but for the time, somewhere else every
//! minute.
//!
//! A game goes on making its music with nobody there, so it is given longer
//! rather than for ever. A video counts as someone watching: its app tells
//! the compositor (seat.rs), and it can be heard. The press that wakes the
//! screen does nothing else (input.rs keeps it).

use std::{
    sync::atomic::{AtomicBool, AtomicU32},
    time::{SystemTime, UNIX_EPOCH},
};

use super::*;
use crate::{motion::Curve, settings::audio};

/// The shade once dimmed: black, this much of it.
const DIM: f32 = 0.6;
/// How long dimming takes, and waking.
const FALL: Duration = Duration::from_secs(3);
const WAKE: Duration = Duration::from_millis(250);
/// How often what can be heard is asked for, once everything else says rest.
const ASK_EVERY: Duration = Duration::from_secs(15);

/// Off when the owner turned it off in Settings.
static OFF: AtomicBool = AtomicBool::new(false);

pub fn set_enabled(on: bool) {
    OFF.store(!on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    !OFF.load(Ordering::Relaxed)
}

/// After how many minutes with nobody there the machine sleeps, or the TV
/// goes off where it may not (sleep.rs). 0 is never, as it starts out: this
/// machine cannot tell what else the TV may be showing.
pub const LEFT_CHOICES: [u32; 4] = [0, 60, 120, 240];

static LEFT: AtomicU32 = AtomicU32::new(0);

pub fn set_left_alone(minutes: u32) {
    LEFT.store(minutes, Ordering::Relaxed);
}

pub fn left_alone() -> u32 {
    LEFT.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Awake,
    Dim,
    Dark,
}

/// One minute here, a second with `MOLCAJETE_IDLE_FAST` (idle.rs).
pub(super) fn minute() -> Duration {
    Duration::from_secs(if idle::fast() { 1 } else { 60 })
}

/// How many minutes nobody has to be there before the screen dims at all.
const FIRST: u32 = 10;

fn first() -> Duration {
    minute() * FIRST
}

/// How long the keyboard and mouse are left alone before the compositor says
/// so. Well before anything dims: only then does it say that they are used
/// again, which a screen already dark as this copy started (`word_left`) is
/// to hear of.
pub(super) const SEAT_AFTER: Duration = Duration::from_secs(3);

/// Where a copy that ends for an update leaves word for the next of when
/// someone was last there: the screen is not to light up, nor to stay up for
/// another hour, for that.
fn word() -> Option<std::path::PathBuf> {
    crate::instance::beside_display(".molcajete.alone")
}

/// The word left, once.
pub(super) fn word_left() -> Option<Instant> {
    let path = word()?;
    let at = std::fs::read_to_string(&path).ok()?.trim().parse().ok()?;
    let _ = std::fs::remove_file(&path);
    let alone = sleep::since_boot().checked_sub(Duration::from_secs(at))?;
    Instant::now().checked_sub(alone)
}

/// How the screen is to be with nobody there for `alone`: `sound` is whether
/// something can be heard, `game` whether that may be a game's own music.
fn stage(alone: Duration, minute: Duration, sound: bool, game: bool) -> Stage {
    let (dim, dark) = match (sound, game) {
        (false, _) => (FIRST, 30),
        (true, true) => (30, 60),
        (true, false) => return Stage::Awake,
    };
    if alone >= minute * dark {
        Stage::Dark
    } else if alone >= minute * dim {
        Stage::Dim
    } else {
        Stage::Awake
    }
}

/// A key this soon after the screen came back is the one that woke it.
const WOKE: Duration = Duration::from_millis(400);

/// The shelves dim by themselves, and turn over pictures nobody sees after
/// this many minutes: black then, whatever can be heard.
const SHELVES: u32 = 60;

fn shelves_stage(alone: Duration, minute: Duration) -> Stage {
    if alone >= minute * SHELVES { Stage::Dark } else { Stage::Awake }
}

/// Whether the sleep timer's last minute is to start, `after` being how
/// long nobody has to be there: not over a video or music, but a game plays
/// on to nobody.
fn goes_off(alone: Duration, after: Option<Duration>, sound: bool, game: bool) -> bool {
    after.is_some_and(|after| alone + sleep::WARN >= after) && (!sound || game)
}

/// Where the time goes in minute `minute`, as parts of the screen: never
/// twice in a row in the same place, and every place in the end.
fn wander(minute: u64) -> (f32, f32) {
    let part = |step: f64| ((minute % 100_000) as f64 * step).fract() as f32;
    (0.06 + 0.76 * part(0.618_034), 0.08 + 0.76 * part(0.754_878))
}

pub(super) struct Rest {
    stage: Stage,
    shade: Tween,
    /// Since when the keyboard and mouse have been called untouched.
    seat: Option<Instant>,
    /// Dark from the start (`word_left`): the home screen's window is black
    /// itself, before there is a layer over it.
    black: bool,
    /// Whether something could be heard, and when that was found out.
    sound: Option<(Instant, bool)>,
    asking: bool,
    /// When the TV was last seen off: turned on by its own remote, someone
    /// is there.
    tv_off: Option<Instant>,
    /// When it was last told to go off with nobody there: where that did
    /// not work, not again a minute later.
    left: Option<Instant>,
    /// Nothing can be drawn over apps here.
    broken: bool,
    /// When the screen last came back.
    woken: Option<Instant>,
}

impl Default for Rest {
    fn default() -> Self {
        Rest { stage: Stage::Awake, shade: Tween::new(0., WAKE), seat: None, sound: None, asking: false, black: false, tv_off: None, left: None, broken: false, woken: None }
    }
}

impl Rest {
    /// With nobody there since `since`, as the copy before this one knew.
    pub(super) fn since(since: Option<Instant>) -> Rest {
        let mut rest = Rest { seat: since, ..Rest::default() };
        if enabled() && since.is_some_and(|since| shelves_stage(since.elapsed(), minute()) == Stage::Dark) {
            rest.set(Stage::Dark, Instant::now());
            rest.shade.jump(1.);
            rest.black = true;
        }
        rest
    }

    /// Whether the home screen's own window is to be black.
    pub(super) fn black(&self) -> bool {
        self.black
    }

    pub(super) fn resting(&self) -> bool {
        self.stage != Stage::Awake
    }

    pub(super) fn dark(&self) -> bool {
        self.stage == Stage::Dark
    }

    /// Whether nobody is there, and whether the screen is still getting
    /// darker for it.
    pub(super) fn falls(&self) -> (bool, bool) {
        (self.resting(), self.resting() && self.shade.moving_at(Instant::now()))
    }

    /// Whether there is any shade on the screen, or is to be.
    pub(super) fn shows(&self) -> bool {
        self.resting() || self.shade.now() > 0.
    }

    fn set(&mut self, stage: Stage, now: Instant) {
        self.stage = stage;
        self.black = false;
        input::RESTING.store(stage != Stage::Awake, Ordering::Relaxed);
        match stage {
            Stage::Awake => self.shade.glide_at(0., now, WAKE, Curve::EASE_OUT),
            Stage::Dim => self.shade.glide_at(DIM, now, FALL, Curve::EASE_OUT),
            Stage::Dark => self.shade.glide_at(1., now, FALL, Curve::EASE_OUT),
        }
    }
}

impl Home {
    /// The keyboard and mouse have been left alone, or are used again.
    pub(super) fn on_seat(&mut self, idle: bool, cx: &mut Context<Self>) {
        self.rest.seat = idle.then(|| self.rest.seat.unwrap_or_else(|| Instant::now() - SEAT_AFTER));
        if !idle {
            if self.shelves_woken() {
                self.rest.woken = Some(Instant::now());
            }
            if self.shelves_in_front() {
                self.last_input = Instant::now();
                cx.notify();
            }
            self.touched(cx);
            // Moved in the last minute of "With nobody here", whose warning
            // was under the shade.
            if self.sleep.left_alone() {
                self.snooze(cx);
            }
        }
    }

    /// Someone is there again.
    pub(super) fn touched(&mut self, cx: &mut Context<Self>) {
        if self.rest.resting() {
            // The shelves come back from their own dimming as well: the
            // press that woke the screen went no further than input.rs.
            self.last_input = Instant::now();
            self.rest.woken = Some(Instant::now());
            self.rest.set(Stage::Awake, Instant::now());
            self.sync_pads();
            cx.notify();
        }
    }

    /// Whether a keyboard's key only wakes the screen, or the shelves, as a
    /// button does. The compositor may have said just before that someone is
    /// there again.
    pub(super) fn key_wakes(&mut self, cx: &mut Context<Self>) -> bool {
        self.touched(cx);
        if self.shelves_woken() {
            self.rest.woken = Some(Instant::now());
            cx.notify();
        }
        self.rest.woken.is_some_and(|at| at.elapsed() < WOKE)
    }

    pub(super) fn on_sounding(&mut self, sound: bool) {
        self.rest.asking = false;
        self.rest.sound = Some((Instant::now(), sound));
    }

    /// How long nobody has touched anything.
    fn alone(&self) -> Duration {
        self.rest.seat.map_or(Duration::ZERO, |seat| seat.elapsed().min(self.unpressed()))
    }

    /// This copy ends for an update.
    pub(super) fn leave_word(&self) {
        let alone = self.alone();
        if alone >= idle::waits().pan
            && let Some(path) = word()
        {
            let _ = std::fs::write(path, sleep::since_boot().saturating_sub(alone).as_secs().to_string());
        }
    }

    /// How long nobody has pressed anything, the TV's own power button
    /// among it. The mouse and what is typed into apps are not known of
    /// while a video plays, which keeps the compositor from saying.
    pub(super) fn unpressed(&self) -> Duration {
        let pads = input::last_used().map_or(Duration::MAX, |at| at.elapsed());
        let tv = self.rest.tv_off.map_or(Duration::MAX, |at| at.elapsed());
        pads.min(self.last_input.elapsed()).min(tv)
    }

    /// Dims the screen, or wakes it, as it is due, and starts the sleep
    /// timer's last minute where nobody has been for as long as was chosen.
    /// Called with every tick.
    pub(super) fn sync_rest(&mut self, cx: &mut Context<Self>) {
        let tv_off = crate::tv::off();
        if tv_off {
            self.rest.tv_off = Some(Instant::now());
        }
        let alone = self.alone();
        // A keyboard left open goes: its own reading of the pads would not see
        // the press that wakes, and an empty search opens one by itself.
        if alone >= first() && enabled() && self.keyboard.is_some() {
            self.put_keyboard_away(cx);
        }
        let nobody = alone >= first()
            && self.keyboard.is_none()
            // People talking are there, whatever they touch.
            && self.talking.call.is_none()
            && !tv_off;
        let shelves = self.shelves_in_front();
        let rests = nobody && enabled() && !self.rest.broken;
        let after = self.left_alone_for().filter(|_| nobody);
        if !rests {
            self.touched(cx);
        } else if shelves {
            self.rest_at(shelves_stage(alone, minute()), alone, cx);
        }
        if after.is_none() && (!rests || shelves) {
            self.rest.sound = None;
            return;
        }
        if !self.rest.asking && self.rest.sound.is_none_or(|(at, _)| at.elapsed() >= ASK_EVERY) {
            self.rest.asking = true;
            let events = self.events.clone();
            // One that cannot be asked may well be playing.
            std::thread::spawn(move || {
                let _ = events.unbounded_send(Event::Sounding(audio::sounding().unwrap_or(true)));
            });
        }
        let Some((_, sound)) = self.rest.sound else { return };
        if rests && !shelves {
            let game = self.screen.active.as_ref().is_some_and(windows::is_game);
            self.rest_at(stage(alone, minute(), sound, game), alone, cx);
        }
        // A game goes on behind the home screen too.
        let tried = self.rest.left.map_or(alone, |at| at.elapsed());
        if goes_off(alone.min(tried), after, sound, self.screen.windows.iter().any(windows::is_game)) {
            self.rest.left = Some(Instant::now());
            eprintln!("molcajete: nobody here for {} min: off in a minute", alone.as_secs() / 60);
            self.sleep.leave(Instant::now());
        }
    }

    fn rest_at(&mut self, stage: Stage, alone: Duration, cx: &mut Context<Self>) {
        if stage != self.rest.stage {
            eprintln!("molcajete: nobody here for {} min: {stage:?}", alone.as_secs() / 60);
            self.rest.set(stage, Instant::now());
            self.sync_pads();
            cx.notify();
        }
    }

    /// How long nobody has to be here before it goes off, if it is to and
    /// can, and nothing is on its way off already.
    fn left_alone_for(&mut self) -> Option<Duration> {
        let minutes = left_alone();
        if minutes == 0 || self.sleep.left(Instant::now()).is_some() || self.sleep_after_stop.is_some() {
            return None;
        }
        // Whether it may sleep is otherwise asked with quick settings open.
        self.ask_sleep_once();
        (self.timer_ends() != sleep::Ends::Nothing).then(|| minute() * minutes)
    }

    /// Nothing can be shown over apps: the pads are not kept for it.
    pub(super) fn cannot_rest(&mut self) {
        self.rest.set(Stage::Awake, Instant::now());
        self.rest.shade.jump(0.);
        self.rest.broken = true;
    }

    pub(super) fn rest_view(&self, window: &mut Window, k: f32) -> Option<gpui::AnyElement> {
        let now = Instant::now();
        if !self.rest.shows() {
            return None;
        }
        if self.rest.shade.moving_at(now) {
            window.request_animation_frame();
        }
        let shade = self.rest.shade.value_at(now);
        let time = ((shade - DIM) / (1. - DIM)).max(0.);
        let minute = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() / 60);
        let (x, y) = wander(minute);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(hsla(0., 0., 0., shade))
                .children((time > 0.).then(|| {
                    div()
                        .absolute()
                        .left(gpui::relative(x))
                        .top(gpui::relative(y))
                        .text_size(px(64. * k))
                        .text_color(rgb(OVERLAY))
                        .opacity(time * 0.6)
                        .child(crate::clock::now())
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_still_picture_rests_and_a_video_does_not() {
        let after = |minutes: u64, sound, game| stage(Duration::from_secs(minutes * 60), Duration::from_secs(60), sound, game);
        // Nothing to hear: dim, then dark.
        assert_eq!(after(9, false, false), Stage::Awake);
        assert_eq!(after(10, false, false), Stage::Dim);
        assert_eq!(after(29, false, true), Stage::Dim);
        assert_eq!(after(30, false, false), Stage::Dark);
        // Someone is watching or listening.
        assert_eq!(after(600, true, false), Stage::Awake);
        // A game plays its music to nobody: a long scene is let be.
        assert_eq!(after(29, true, true), Stage::Awake);
        assert_eq!(after(30, true, true), Stage::Dim);
        assert_eq!(after(60, true, true), Stage::Dark);
    }

    #[test]
    fn the_shelves_go_black_after_an_hour() {
        let minutes = |minutes: u64| Duration::from_secs(minutes * 60);
        assert_eq!(shelves_stage(minutes(59), minutes(1)), Stage::Awake);
        assert_eq!(shelves_stage(minutes(60), minutes(1)), Stage::Dark);
    }

    #[test]
    fn it_goes_off_left_alone_only_when_told_to_and_not_over_a_video() {
        let hour = Duration::from_secs(3600);
        let last = hour - sleep::WARN;
        assert!(!goes_off(hour * 24, None, false, false));
        assert!(!goes_off(last - Duration::from_secs(1), Some(hour), false, false));
        assert!(goes_off(last, Some(hour), false, false));
        assert!(!goes_off(hour * 3, Some(hour), true, false));
        // A game's own music.
        assert!(goes_off(last, Some(hour), true, true));
    }

    #[test]
    fn the_time_wanders_and_stays_on_the_screen() {
        let mut last = wander(0);
        for minute in 1..3000 {
            let (x, y) = wander(minute);
            assert!((0.05..0.84).contains(&x) && (0.05..0.86).contains(&y), "{minute}: {x} {y}");
            assert!((x - last.0).abs() + (y - last.1).abs() > 0.1, "{minute} stays put");
            last = (x, y);
        }
    }
}
