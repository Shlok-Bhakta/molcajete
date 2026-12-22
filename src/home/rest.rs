//! Rest for the panel while something other than the shelves is up: Big
//! Picture, a page of the browser, the desktop, a paused video, a page of
//! the home screen's own. The shelves look after themselves (idle.rs); the
//! rest would sit there all night, as bright as ever. With nobody at a
//! controller, a keyboard or a mouse for a while and nothing playing, the
//! screen dims, and later goes black but for the time, somewhere else every
//! minute.
//!
//! A game goes on making its music with nobody there, so it is given longer
//! rather than for ever. A video counts as someone watching: its app tells
//! the compositor (seat.rs), and it can be heard. The press that wakes the
//! screen does nothing else (input.rs keeps it).

use std::{
    sync::atomic::AtomicBool,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    Awake,
    Dim,
    Dark,
}

/// One minute here, a second with `MOLCAJETE_IDLE_FAST` (idle.rs).
fn minute() -> Duration {
    Duration::from_secs(if idle::fast() { 1 } else { 60 })
}

/// How many minutes nobody has to be there before the screen dims at all.
const FIRST: u32 = 10;

fn first() -> Duration {
    minute() * FIRST
}

/// How long the keyboard and mouse are left alone before the compositor says
/// so: soon enough for the shelves' own dimming too, which a mouse moved is
/// to end like anything else.
pub(super) fn seat_after() -> Duration {
    first().min(idle::waits().dim)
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
    /// Whether something could be heard, and when that was found out.
    sound: Option<(Instant, bool)>,
    asking: bool,
    /// Nothing can be drawn over apps here.
    broken: bool,
}

impl Default for Rest {
    fn default() -> Self {
        Rest { stage: Stage::Awake, shade: Tween::new(0., WAKE), seat: None, sound: None, asking: false, broken: false }
    }
}

impl Rest {
    pub(super) fn resting(&self) -> bool {
        self.stage != Stage::Awake
    }

    pub(super) fn dark(&self) -> bool {
        self.stage == Stage::Dark
    }

    /// Whether there is any shade on the screen, or is to be.
    pub(super) fn shows(&self) -> bool {
        self.resting() || self.shade.now() > 0.
    }

    fn set(&mut self, stage: Stage, now: Instant) {
        self.stage = stage;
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
        self.rest.seat = idle.then(Instant::now);
        if !idle {
            if self.shelves_in_front() {
                self.last_input = Instant::now();
                cx.notify();
            }
            self.touched(cx);
        }
    }

    /// Someone is there again.
    pub(super) fn touched(&mut self, cx: &mut Context<Self>) {
        if self.rest.resting() {
            self.rest.set(Stage::Awake, Instant::now());
            self.sync_pads();
            cx.notify();
        }
    }

    pub(super) fn on_sounding(&mut self, sound: bool) {
        self.rest.asking = false;
        self.rest.sound = Some((Instant::now(), sound));
    }

    /// How long nobody has touched anything.
    fn alone(&self) -> Duration {
        let Some(seat) = self.rest.seat else { return Duration::ZERO };
        let pads = input::last_used().map_or_else(|| self.started.elapsed(), |at| at.elapsed());
        (seat_after() + seat.elapsed()).min(pads).min(self.last_input.elapsed())
    }

    /// Dims the screen, or wakes it, as it is due. Called with every tick.
    pub(super) fn sync_rest(&mut self, cx: &mut Context<Self>) {
        let alone = self.alone();
        let may = enabled()
            && !self.rest.broken
            && alone >= first()
            && !self.shelves_in_front()
            // Its own pads' reading would not see the press that wakes.
            && self.keyboard.is_none()
            // People talking are there, whatever they touch.
            && self.talking.call.is_none()
            && !crate::tv::off();
        if !may {
            self.rest.sound = None;
            return self.touched(cx);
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
        let game = self.screen.active.as_ref().is_some_and(windows::is_game);
        let stage = stage(alone, minute(), sound, game);
        if stage != self.rest.stage {
            eprintln!("molcajete: nobody here for {} min: {stage:?}", alone.as_secs() / 60);
            self.rest.set(stage, Instant::now());
            self.sync_pads();
            cx.notify();
        }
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
                        .child(corner::clock())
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
