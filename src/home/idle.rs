//! Care for the panel while the home screen is in front and nobody touches
//! anything. After a while the picture starts a very slow pan and zoom;
//! later the whole screen dims and the picture turns over to other shows'
//! and games' pictures now and then, with long crossfades. Any input puts
//! everything back at once.
//!
//! `MOLCAJETE_IDLE_FAST=1` (in a test copy) shortens the waits (pan after 10 s, dim after
//! 20 s, a new picture every 12 s) for trying it out and for screenshots.

use std::{
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

use super::{Home, backdrop::Pan};

/// The screen's brightness once dimmed.
pub(super) const DIM_TO: f32 = 0.55;
/// How long dimming takes; waking brightens the screen in a moment.
const DIM_FADE: Duration = Duration::from_secs(3);
/// How long the picture takes to turn over while dimmed.
pub(super) const TURN_FADE: Duration = Duration::from_secs(4);

/// How often the screen is drawn while the TV is off, or black (rest.rs). Not never: a TV that
/// only dropped off the network is still on, and the picture must go on
/// moving on it.
const TV_OFF_REDRAW: Duration = Duration::from_secs(10);

/// How long without input before the pan starts, before the screen dims,
/// and between pictures while dimmed.
pub(super) struct Waits {
    pub pan: Duration,
    pub dim: Duration,
    pub turn: Duration,
}

/// Whether a test copy is to be quick about it.
pub(super) fn fast() -> bool {
    crate::test_copy() && std::env::var_os("MOLCAJETE_IDLE_FAST").is_some_and(|value| value == "1")
}

pub(super) fn waits() -> &'static Waits {
    static WAITS: OnceLock<Waits> = OnceLock::new();
    WAITS.get_or_init(|| {
        if fast() {
            Waits { pan: Duration::from_secs(10), dim: Duration::from_secs(20), turn: Duration::from_secs(12) }
        } else {
            Waits { pan: Duration::from_secs(120), dim: Duration::from_secs(300), turn: Duration::from_secs(90) }
        }
    })
}

/// The pan and zoom `time` after it started: in and out by up to 5% over
/// four minutes, wandering sideways and a little up and down. It starts at
/// rest and gathers speed slowly, so the start is not seen.
pub(super) fn pan(time: Duration) -> Pan {
    let t = time.as_secs_f32();
    let tau = std::f32::consts::TAU;
    let swell = (1. - (t * tau / 240.).cos()) / 2.;
    Pan { zoom: 0.05 * swell, x: (t * tau / 300.).sin() * swell.sqrt(), y: (t * tau / 410.).sin() * 0.6 * swell.sqrt() }
}

/// How dim the screen is, 0 (not at all) to 1 (fully), `time` after dimming started.
pub(super) fn dimmed(time: Duration) -> f32 {
    let t = (time.as_secs_f32() / DIM_FADE.as_secs_f32()).min(1.);
    t * t * (3. - 2. * t)
}

/// Whether the dimming is still on its way down.
pub(super) fn dimming(time: Duration) -> bool {
    time < DIM_FADE
}

impl Home {
    /// How long the home screen has been in front with nothing pressed, or
    /// zero while something else (a details page, the Quick Connect code)
    /// is up or the home screen is behind another window.
    pub(super) fn idle_for(&self) -> Duration {
        if self.shelves_in_front() { self.last_input.elapsed() } else { Duration::ZERO }
    }

    /// Whether the shelves were dimmed. A press then only wakes them, as
    /// everywhere else (rest.rs): they show another picture than the focused
    /// tile's, and nobody means to start what they cannot see.
    pub(super) fn shelves_woken(&mut self) -> bool {
        let dimmed = self.idle_for() >= waits().dim;
        if dimmed {
            self.last_input = Instant::now();
        }
        dimmed
    }

    /// Whether the shelves are what is seen, with no page or window over
    /// them (which rest.rs looks after).
    pub(super) fn shelves_in_front(&self) -> bool {
        self.screen.home_in_front()
            && self.detail.is_none()
            && self.tile_menu.is_none()
            && self.search.is_none()
            && self.settings.is_none()
            && self.requests.is_none()
            && self.connect_code.is_none()
    }

    /// Whether nobody can be looking: the TV is off, and nothing has been
    /// pressed for as long as the pan waits.
    pub(super) fn unwatched(&self) -> bool {
        self.last_input.elapsed() >= waits().pan && self.player.is_none() && crate::tv::off()
    }

    /// Whether this tick draws the screen again. Every frame is a whole 4K
    /// picture for the compositor too, all day long with the TV off.
    pub(super) fn tick_draws(&mut self) -> bool {
        let draws = !(self.unwatched() || self.rest.dark()) || self.drawn_at.elapsed() >= TV_OFF_REDRAW;
        if draws {
            self.drawn_at = Instant::now();
        }
        draws
    }

    /// How often the screen redraws when nothing is animating: a few times
    /// a second while the pan runs, twice a second otherwise (the drift and
    /// the clock need no more).
    pub(super) fn tick(&self) -> Duration {
        // Out of sight with no video of its own, nothing it shows moves: the
        // sleep timer and the minute away need no more than a second. Nor
        // with the TV off (`tick_draws`).
        if (!self.screen.home_in_front() && self.player.is_none()) || self.unwatched() {
            Duration::from_secs(1)
        } else if self.idle_for() >= waits().pan {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(500)
        }
    }

    /// The picture for turn `turn` of the dimmed screen: the shelves'
    /// pictures in order, skipping the one already showing. The list keeps
    /// the showing picture in it, so its order stays the same from turn to
    /// turn and every picture comes round.
    pub(super) fn turn_picture(&self, turn: usize, now_showing: Option<&PathBuf>) -> Option<PathBuf> {
        let mut pictures: Vec<&PathBuf> = Vec::new();
        for picture in self.shelves.iter().flat_map(|shelf| &shelf.items).filter_map(|item| item.hero.as_ref()) {
            if !pictures.contains(&picture) {
                pictures.push(picture);
            }
        }
        turn_pick(&pictures, turn, now_showing)
    }
}

/// The picture for idle turn `turn` among `pictures`, never the one
/// `now_showing`; none when there is nothing else to show.
fn turn_pick(pictures: &[&PathBuf], turn: usize, now_showing: Option<&PathBuf>) -> Option<PathBuf> {
    let others = pictures.iter().filter(|picture| Some(**picture) != now_showing).count();
    if others == 0 {
        return None;
    }
    let at = turn % pictures.len();
    let pick = if Some(pictures[at]) == now_showing { pictures[(at + 1) % pictures.len()] } else { pictures[at] };
    Some(pick.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pan_starts_still_and_stays_gentle() {
        // The first frame after input is exactly where it was.
        let still = pan(Duration::ZERO);
        assert_eq!((still.zoom, still.x, still.y), (0., 0., 0.));
        for second in (0..1200).step_by(7) {
            let at = pan(Duration::from_secs(second));
            assert!((0. ..=0.05).contains(&at.zoom), "zoom {} at {second} s", at.zoom);
            assert!(at.x.abs() <= 1. && at.y.abs() <= 0.6, "({}, {}) at {second} s", at.x, at.y);
        }
    }

    #[test]
    fn the_screen_dims_smoothly_over_three_seconds_and_stays_dim() {
        assert_eq!(dimmed(Duration::ZERO), 0.);
        assert!(dimming(Duration::from_millis(2999)) && !dimming(DIM_FADE));
        let mut last = 0.;
        for tenth in 1..=40 {
            let now = dimmed(Duration::from_millis(tenth * 100));
            assert!(now >= last && now <= 1., "{now} after {last}");
            last = now;
        }
        assert_eq!(dimmed(Duration::from_secs(60)), 1.);
    }

    #[test]
    fn an_idle_turn_never_shows_the_picture_already_up() {
        let (a, b, c) = (PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c"));
        let pictures = [&a, &b, &c];
        for turn in 0..12 {
            assert_ne!(turn_pick(&pictures, turn, Some(&b)), Some(b.clone()), "turn {turn}");
        }
        // Turns go round all the others.
        let picked: std::collections::HashSet<_> = (0..6).filter_map(|turn| turn_pick(&pictures, turn, Some(&a))).collect();
        assert_eq!(picked, [b.clone(), c.clone()].into_iter().collect());
        // Nothing else to show: no turn.
        assert_eq!(turn_pick(&[&a], 3, Some(&a)), None);
        assert_eq!(turn_pick(&[], 0, None), None);
        assert_eq!(turn_pick(&[&a], 0, None), Some(a.clone()));
    }
}
