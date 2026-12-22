//! Motion shared by every surface: one set of lengths and curves, a value
//! that glides to a target, and something that fades in and out.
//!
//! Things arriving ease out (fast, then settling); things leaving ease in
//! (a moment, then gone). A new target always starts from where the value
//! is now, never from the start, so motion can be interrupted. Nothing here
//! asks for frames: callers ask for one while `moving` is true, so the app
//! goes quiet the moment everything has landed.

use std::time::{Duration, Instant};

/// Focus moving, a tile growing, a colour or a number changing.
pub const QUICK: Duration = Duration::from_millis(150);
/// A row or list sliding along, the timeline gliding to a new spot.
pub const SLIDE: Duration = Duration::from_millis(220);
/// Panels, notices and pages arriving.
pub const ENTER: Duration = Duration::from_millis(220);
/// Panels, notices and pages leaving: a little quicker than arriving.
pub const LEAVE: Duration = Duration::from_millis(180);
/// One big picture replacing another behind everything.
pub const CROSSFADE: Duration = Duration::from_millis(260);

/// Eased (out) progress, 0 to 1, of something that started at `since` and
/// takes `length`.
pub fn ease(since: Instant, length: Duration) -> f32 {
    if length.is_zero() {
        return 1.;
    }
    Curve::EASE_OUT.at(since.elapsed().as_secs_f32() / length.as_secs_f32())
}

/// A CSS-style cubic Bézier timing curve from (0, 0) to (1, 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl Curve {
    /// Arriving: starts fast, settles gently (CSS "ease-out-cubic").
    pub const EASE_OUT: Curve = Curve::new(0.215, 0.61, 0.355, 1.);
    /// Leaving: starts gently, ends fast (CSS "ease-in-cubic").
    pub const EASE_IN: Curve = Curve::new(0.55, 0.055, 0.675, 0.19);

    /// The two control points. `x1` and `x2` must be within 0 to 1; a `y`
    /// outside 0 to 1 overshoots.
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Curve {
        Curve { x1, y1, x2, y2 }
    }

    fn bezier(a: f32, b: f32, s: f32) -> f32 {
        // B(s) = 3(1-s)²s·a + 3(1-s)s²·b + s³
        let r = 1. - s;
        3. * r * r * s * a + 3. * r * s * s * b + s * s * s
    }

    fn slope(a: f32, b: f32, s: f32) -> f32 {
        let r = 1. - s;
        3. * r * r * a + 6. * r * s * (b - a) + 3. * s * s * (1. - b)
    }

    /// How far along (0 to 1, more if it overshoots) at time `t` (0 to 1).
    pub fn at(&self, t: f32) -> f32 {
        let t = t.clamp(0., 1.);
        if t == 0. || t == 1. {
            return t;
        }
        // Find the curve parameter whose x is `t`: Newton's method, then
        // bisection if it has not settled (flat spots).
        let mut s = t;
        for _ in 0..8 {
            let error = Self::bezier(self.x1, self.x2, s) - t;
            if error.abs() < 1e-6 {
                return Self::bezier(self.y1, self.y2, s);
            }
            let slope = Self::slope(self.x1, self.x2, s);
            if slope.abs() < 1e-6 {
                break;
            }
            s = (s - error / slope).clamp(0., 1.);
        }
        let (mut low, mut high) = (0f32, 1f32);
        s = t;
        for _ in 0..40 {
            let x = Self::bezier(self.x1, self.x2, s);
            if (x - t).abs() < 1e-6 {
                break;
            }
            if x < t { low = s } else { high = s }
            s = (low + high) / 2.;
        }
        Self::bezier(self.y1, self.y2, s)
    }
}

/// A number that glides to its target along a curve.
#[derive(Clone, Debug)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    /// The current glide's length, and the usual one for `set_at`.
    length: Duration,
    usual: Duration,
    curve: Curve,
}

impl Tween {
    /// Resting at `value`; later targets glide over `length`, easing out.
    pub fn new(value: f32, length: Duration) -> Tween {
        Tween { from: value, to: value, start: Instant::now(), length, usual: length, curve: Curve::EASE_OUT }
    }

    /// Where it is at `now`.
    pub fn value_at(&self, now: Instant) -> f32 {
        if self.from == self.to || self.length.is_zero() {
            return self.to;
        }
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.length.as_secs_f32();
        if t >= 1. {
            return self.to;
        }
        self.from + (self.to - self.from) * self.curve.at(t)
    }

    pub fn now(&self) -> f32 {
        self.value_at(Instant::now())
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Glides to `to` from wherever it is at `now`, over its usual length.
    pub fn set_at(&mut self, to: f32, now: Instant) {
        let usual = self.usual;
        self.glide_at(to, now, usual, Curve::EASE_OUT);
    }

    pub fn set(&mut self, to: f32) {
        self.set_at(to, Instant::now());
    }

    /// Glides to `to` from wherever it is at `now`, over `length` along
    /// `curve`. A target it is already heading for changes nothing.
    pub fn glide_at(&mut self, to: f32, now: Instant, length: Duration, curve: Curve) {
        if to == self.to {
            return;
        }
        self.from = self.value_at(now);
        self.to = to;
        self.start = now;
        self.length = length;
        self.curve = curve;
    }

    /// Moves the target to `to` at `now` without making the glide longer:
    /// from where it is, landing when it would have landed anyway. Not
    /// gliding, it goes straight there.
    pub fn nudge_at(&mut self, to: f32, now: Instant) {
        if !self.moving_at(now) {
            self.jump(to);
            return;
        }
        let left = (self.start + self.length).saturating_duration_since(now);
        let curve = self.curve;
        self.glide_at(to, now, left, curve);
    }

    /// How much of the way it still has to go at `now`: 1 just set off, 0
    /// landed.
    pub fn left_at(&self, now: Instant) -> f32 {
        if self.from == self.to {
            return 0.;
        }
        ((self.value_at(now) - self.to) / (self.from - self.to)).clamp(0., 1.)
    }

    /// Goes straight to `value`, with no glide.
    pub fn jump(&mut self, value: f32) {
        self.from = value;
        self.to = value;
    }

    /// True until it has landed on its target.
    pub fn moving_at(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.start) < self.length
    }

    pub fn moving(&self) -> bool {
        self.moving_at(Instant::now())
    }
}

/// Something that fades in when it appears and out when it is sent away:
/// 0 is gone, 1 is fully shown. Sending it away halfway in fades it out
/// from halfway, over half the time, and the other way round.
#[derive(Clone, Debug)]
pub struct Presence {
    shown: Tween,
    enter: Duration,
    leave: Duration,
}

impl Presence {
    /// Not shown.
    pub fn hidden(enter: Duration, leave: Duration) -> Presence {
        Presence { shown: Tween::new(0., enter), enter, leave }
    }

    /// Starting to come in at `now`.
    pub fn entering_at(enter: Duration, leave: Duration, now: Instant) -> Presence {
        let mut presence = Presence::hidden(enter, leave);
        presence.show_at(now);
        presence
    }

    pub fn show_at(&mut self, now: Instant) {
        let left = 1. - self.shown.value_at(now);
        self.shown.glide_at(1., now, self.enter.mul_f32(left.clamp(0., 1.)), Curve::EASE_OUT);
    }

    /// Sends it away at `now`. Returns when it will be gone.
    pub fn hide_at(&mut self, now: Instant) -> Instant {
        let left = self.shown.value_at(now);
        let length = self.leave.mul_f32(left.clamp(0., 1.));
        self.shown.glide_at(0., now, length, Curve::EASE_IN);
        now + length
    }

    /// Shows it at `now` if `up`, else sends it away.
    pub fn set_at(&mut self, up: bool, now: Instant) {
        if up {
            self.show_at(now);
        } else {
            self.hide_at(now);
        }
    }

    /// How shown it is at `now`, 0 to 1.
    pub fn value_at(&self, now: Instant) -> f32 {
        self.shown.value_at(now).clamp(0., 1.)
    }

    /// True from being shown until it is sent away.
    pub fn up(&self) -> bool {
        self.shown.target() == 1.
    }

    /// True once it has been sent away and has finished fading out.
    pub fn gone_at(&self, now: Instant) -> bool {
        !self.up() && !self.shown.moving_at(now)
    }

    pub fn moving_at(&self, now: Instant) -> bool {
        self.shown.moving_at(now)
    }
}

/// Something that opens over a page and closes again, a panel say. It reads
/// as the `Option` of what is open; what was closed is kept until it has
/// faded out.
pub struct Fading<T> {
    open: Option<T>,
    closed: Option<T>,
    shown: Presence,
}

impl<T> Default for Fading<T> {
    fn default() -> Fading<T> {
        Fading { open: None, closed: None, shown: Presence::hidden(QUICK, QUICK) }
    }
}

impl<T> Fading<T> {
    pub fn open(&mut self, what: T) {
        *self = Fading { open: Some(what), closed: None, shown: Presence::entering_at(QUICK, QUICK, Instant::now()) };
    }

    pub fn close(&mut self) {
        if let Some(what) = self.open.take() {
            self.closed = Some(what);
            self.shown.hide_at(Instant::now());
        }
    }

    /// What there is to draw, open or on its way out, and how much of it
    /// shows, 0 to 1.
    pub fn drawn(&self) -> Option<(&T, f32)> {
        let now = Instant::now();
        let what = self.open.as_ref().or(self.closed.as_ref().filter(|_| !self.shown.gone_at(now)))?;
        Some((what, self.shown.value_at(now)))
    }

    pub fn moving(&self) -> bool {
        self.shown.moving_at(Instant::now())
    }
}

impl<T> std::ops::Deref for Fading<T> {
    type Target = Option<T>;
    fn deref(&self) -> &Option<T> {
        &self.open
    }
}

impl<T> std::ops::DerefMut for Fading<T> {
    fn deref_mut(&mut self) -> &mut Option<T> {
        &mut self.open
    }
}

/// Colour `a` turning into `b` as `t` goes from 0 to 1.
pub fn mix(a: u32, b: u32, t: f32) -> gpui::Hsla {
    let (a, b): (gpui::Rgba, gpui::Rgba) = (gpui::rgb(a), gpui::rgb(b));
    let t = t.clamp(0., 1.);
    let lerp = |x: f32, y: f32| x + (y - x) * t;
    gpui::Rgba { r: lerp(a.r, b.r), g: lerp(a.g, b.g), b: lerp(a.b, b.b), a: 1. }.into()
}

/// Focus among things named by `K`: the newly focused one lights up (easing
/// out) while every one that had focus fades back (easing in), however
/// quickly focus moves on.
#[derive(Clone, Debug)]
pub struct Highlight<K> {
    lit: Vec<(K, Tween)>,
    on: Option<K>,
    length: Duration,
}

impl<K: PartialEq + Copy> Highlight<K> {
    /// `key` focused already, with no fade.
    pub fn at(key: K, length: Duration) -> Highlight<K> {
        Highlight { lit: vec![(key, Tween::new(1., length))], on: Some(key), length }
    }

    /// Moves focus to `key` (or to nothing) at `now`.
    pub fn focus_at(&mut self, key: impl Into<Option<K>>, now: Instant) {
        let key = key.into();
        if self.on == key {
            return;
        }
        for (_, tween) in self.lit.iter_mut().filter(|(other, _)| Some(*other) != key) {
            tween.glide_at(0., now, self.length, Curve::EASE_IN);
        }
        if let Some(key) = key {
            match self.lit.iter_mut().find(|(other, _)| *other == key) {
                Some((_, tween)) => tween.glide_at(1., now, self.length, Curve::EASE_OUT),
                None => {
                    let mut tween = Tween::new(0., self.length);
                    tween.set_at(1., now);
                    self.lit.push((key, tween));
                }
            }
        }
        self.on = key;
        self.lit.retain(|(other, tween)| Some(*other) == key || tween.moving_at(now) || tween.target() > 0.);
    }

    /// How lit `key` is at `now`, 0 to 1.
    pub fn value_at(&self, key: K, now: Instant) -> f32 {
        self.lit.iter().filter(|(other, _)| *other == key).map(|(_, tween)| tween.value_at(now)).sum::<f32>().clamp(0., 1.)
    }

    pub fn now(&self, key: K) -> f32 {
        self.value_at(key, Instant::now())
    }

    pub fn moving_at(&self, now: Instant) -> bool {
        self.lit.iter().any(|(_, tween)| tween.moving_at(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINEAR: Curve = Curve::new(0., 0., 1., 1.);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_panel_closed_is_drawn_until_it_has_faded() {
        let mut panel = Fading::default();
        assert!(panel.is_none() && panel.drawn().is_none());
        panel.open("menu");
        assert!(panel.moving() && panel.drawn().is_some_and(|(what, _)| *what == "menu"));
        panel.shown = Presence::entering_at(Duration::ZERO, QUICK, Instant::now());
        panel.close();
        assert!(panel.is_none(), "takes no more presses");
        assert!(panel.drawn().is_some_and(|(what, shown)| *what == "menu" && shown > 0.));
        panel.shown = Presence::hidden(QUICK, QUICK);
        assert!(panel.drawn().is_none() && !panel.moving());
        // Closed twice, or with nothing open, is nothing.
        panel.close();
        assert!(panel.drawn().is_none());
    }

    #[test]
    fn curves_start_at_zero_and_end_at_one() {
        for curve in [Curve::EASE_OUT, Curve::EASE_IN, LINEAR] {
            assert_eq!(curve.at(0.), 0.);
            assert_eq!(curve.at(1.), 1.);
            assert_eq!(curve.at(-1.), 0.);
            assert_eq!(curve.at(2.), 1.);
        }
    }

    #[test]
    fn curves_rise_steadily_without_overshoot() {
        for curve in [Curve::EASE_OUT, Curve::EASE_IN, LINEAR] {
            let mut last = 0.;
            for step in 1..=200 {
                let value = curve.at(step as f32 / 200.);
                assert!(value >= last - 1e-5, "{curve:?} fell at {step}");
                assert!((0. ..=1.).contains(&value), "{curve:?} left 0..1 at {step}: {value}");
                last = value;
            }
        }
    }

    #[test]
    fn ease_out_is_ahead_and_ease_in_behind() {
        // Halfway through the time, ease-out has covered most of the way and
        // ease-in little of it.
        assert!(Curve::EASE_OUT.at(0.5) > 0.8, "{}", Curve::EASE_OUT.at(0.5));
        assert!(Curve::EASE_IN.at(0.5) < 0.2, "{}", Curve::EASE_IN.at(0.5));
        assert!((LINEAR.at(0.3) - 0.3).abs() < 1e-4);
    }

    #[test]
    fn matches_the_cubic_ease_out_it_replaces() {
        // The old `ease` was 1 - (1 - t)³; the new curve is CSS's version of it.
        for step in 0..=20 {
            let t = step as f32 / 20.;
            let old = 1. - (1. - t).powi(3);
            assert!((Curve::EASE_OUT.at(t) - old).abs() < 0.03, "at {t}: {} vs {old}", Curve::EASE_OUT.at(t));
        }
    }

    #[test]
    fn an_overshooting_curve_overshoots() {
        let back = Curve::new(0.34, 1.56, 0.64, 1.);
        assert!((0..100).map(|step| back.at(step as f32 / 100.)).any(|value| value > 1.));
    }

    #[test]
    fn a_tween_glides_and_lands() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        assert!(!tween.moving_at(start));
        tween.set_at(100., start);
        assert_eq!(tween.value_at(start), 0.);
        assert!(tween.moving_at(start + ms(100)));
        let middle = tween.value_at(start + ms(100));
        assert!(middle > 50. && middle < 100., "{middle}");
        assert_eq!(tween.value_at(start + ms(200)), 100.);
        assert!(!tween.moving_at(start + ms(200)));
        assert_eq!(tween.value_at(start + ms(5000)), 100.);
    }

    #[test]
    fn a_new_target_starts_from_where_it_is() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        tween.set_at(100., start);
        let then = start + ms(60);
        let there = tween.value_at(then);
        tween.set_at(-50., then);
        // No jump: the same value the moment it is retargeted.
        assert!((tween.value_at(then) - there).abs() < 1e-4);
        // And the whole length again from there, landing on the new target.
        assert!(tween.moving_at(then + ms(199)));
        assert_eq!(tween.value_at(then + ms(200)), -50.);
    }

    #[test]
    fn the_same_target_does_not_restart() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        tween.set_at(10., start);
        tween.set_at(10., start + ms(150));
        assert!(!tween.moving_at(start + ms(200)));
    }

    #[test]
    fn a_tween_never_passes_its_target() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        tween.set_at(1., start);
        for step in 0..=250 {
            let value = tween.value_at(start + ms(step));
            assert!((0. ..=1.).contains(&value), "{value} at {step} ms");
        }
    }

    #[test]
    fn a_nudge_keeps_the_landing_time() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        tween.set_at(100., start);
        let then = start + ms(150);
        let there = tween.value_at(then);
        tween.nudge_at(101., then);
        assert!((tween.value_at(then) - there).abs() < 1e-4);
        assert!(!tween.moving_at(start + ms(200)), "lands on time");
        assert_eq!(tween.value_at(start + ms(200)), 101.);
        // At rest, a nudge just moves it.
        tween.nudge_at(102., start + ms(300));
        assert_eq!(tween.value_at(start + ms(300)), 102.);
        assert_eq!(tween.left_at(start + ms(300)), 0.);
        // And the next glide takes its usual time, not the nudge's.
        tween.set_at(500., start + ms(400));
        assert_eq!(tween.left_at(start + ms(400)), 1.);
        assert!(tween.left_at(start + ms(500)) > 0. && tween.left_at(start + ms(500)) < 0.2);
        tween.jump(102.);
        tween.set_at(500., start + ms(400));
        assert!(tween.moving_at(start + ms(599)));
        assert_eq!(tween.value_at(start + ms(600)), 500.);
    }

    #[test]
    fn jump_goes_straight_there() {
        let start = Instant::now();
        let mut tween = Tween::new(0., ms(200));
        tween.set_at(100., start);
        tween.jump(30.);
        assert_eq!(tween.value_at(start + ms(10)), 30.);
        assert!(!tween.moving_at(start + ms(10)));
    }

    #[test]
    fn presence_fades_in_and_out() {
        let start = Instant::now();
        let mut pop = Presence::entering_at(ms(200), ms(100), start);
        assert!(pop.up());
        assert_eq!(pop.value_at(start), 0.);
        assert!(pop.value_at(start + ms(100)) > 0.5, "eases out on the way in");
        assert_eq!(pop.value_at(start + ms(200)), 1.);
        assert!(!pop.moving_at(start + ms(200)));

        let leave = start + ms(1000);
        pop.hide_at(leave);
        assert!(!pop.up());
        assert!(!pop.gone_at(leave + ms(50)));
        assert!(pop.value_at(leave + ms(50)) > 0.5, "eases in on the way out");
        assert_eq!(pop.value_at(leave + ms(100)), 0.);
        assert!(pop.gone_at(leave + ms(100)));
    }

    #[test]
    fn presence_turns_around_where_it_is() {
        let start = Instant::now();
        let mut pop = Presence::entering_at(ms(200), ms(200), start);
        let turn = start + ms(40);
        let there = pop.value_at(turn);
        assert!(there > 0. && there < 1.);
        pop.hide_at(turn);
        assert!((pop.value_at(turn) - there).abs() < 1e-4, "no jump when sent away mid-fade");
        // Partly in, it takes only part of the time to go.
        assert!(pop.gone_at(turn + ms(200).mul_f32(there) + ms(1)));
        // And back again, from wherever it got to.
        let back = turn + ms(20);
        let there = pop.value_at(back);
        pop.show_at(back);
        assert!((pop.value_at(back) - there).abs() < 1e-4);
        assert_eq!(pop.value_at(back + ms(200)), 1.);
    }

    #[test]
    fn highlight_fades_every_old_focus_back() {
        let start = Instant::now();
        let mut focus = Highlight::at(0, ms(100));
        assert_eq!(focus.value_at(0, start), 1.);
        assert!(!focus.moving_at(start));
        focus.focus_at(1, start);
        // Quickly on again: both earlier ones fade, none snaps off.
        let soon = start + ms(30);
        let one = focus.value_at(1, soon);
        focus.focus_at(2, soon);
        assert!((focus.value_at(1, soon) - one).abs() < 1e-4);
        assert!(focus.value_at(0, soon) > 0.);
        let later = soon + ms(100);
        assert_eq!(focus.value_at(2, later), 1.);
        assert_eq!(focus.value_at(1, later), 0.);
        assert_eq!(focus.value_at(0, later), 0.);
        assert!(!focus.moving_at(later));
        // Back to one still fading out picks it up where it is.
        focus.focus_at(1, later);
        let mid = later + ms(20);
        let up = focus.value_at(1, mid);
        focus.focus_at(2, mid);
        focus.focus_at(1, mid);
        assert!((focus.value_at(1, mid) - up).abs() < 1e-4);
        focus.focus_at(None, mid);
        assert_eq!(focus.value_at(1, mid + ms(100)), 0.);
        assert_eq!(focus.value_at(2, mid + ms(100)), 0.);
    }

    #[test]
    fn highlight_eases_out_coming_and_in_going() {
        let start = Instant::now();
        let mut focus = Highlight::at(0, ms(100));
        focus.focus_at(1, start);
        let half = start + ms(50);
        assert!(focus.value_at(1, half) > 0.8, "the new focus is nearly there");
        assert!(focus.value_at(0, half) > 0.8, "the old one has barely started to go");
    }

    #[test]
    fn showing_something_shown_changes_nothing() {
        let start = Instant::now();
        let mut pop = Presence::entering_at(ms(200), ms(200), start);
        let later = start + ms(300);
        pop.show_at(later);
        assert_eq!(pop.value_at(later), 1.);
        assert!(!pop.moving_at(later));
        let mut gone = Presence::hidden(ms(200), ms(200));
        gone.hide_at(start);
        assert!(gone.gone_at(start));
    }
}
