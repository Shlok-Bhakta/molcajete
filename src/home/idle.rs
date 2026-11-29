//! Care for the panel while the home screen is in front and nobody touches
//! anything. After a while the picture starts a very slow pan and zoom;
//! later the whole screen dims and the picture turns over to other shows'
//! and games' pictures now and then, with long crossfades. Any input puts
//! everything back at once.
//!
//! `MOLCAJETE_IDLE_FAST=1` shortens the waits (pan after 10 s, dim after
//! 20 s, a new picture every 12 s) for trying it out and for screenshots.

use std::{
    path::PathBuf,
    sync::OnceLock,
    time::Duration,
};

use super::{Home, backdrop::Pan};

/// The screen's brightness once dimmed.
pub(super) const DIM_TO: f32 = 0.55;
/// How long dimming takes; waking brightens the screen in a moment.
const DIM_FADE: Duration = Duration::from_secs(3);
/// How long the picture takes to turn over while dimmed.
pub(super) const TURN_FADE: Duration = Duration::from_secs(4);

/// How long without input before the pan starts, before the screen dims,
/// and between pictures while dimmed.
pub(super) struct Waits {
    pub pan: Duration,
    pub dim: Duration,
    pub turn: Duration,
}

pub(super) fn waits() -> &'static Waits {
    static WAITS: OnceLock<Waits> = OnceLock::new();
    WAITS.get_or_init(|| {
        if std::env::var_os("MOLCAJETE_IDLE_FAST").is_some_and(|value| value == "1") {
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
        if self.screen.home_in_front() && self.detail.is_none() && self.search.is_none() && self.settings.is_none() && self.connect_code.is_none() {
            self.last_input.elapsed()
        } else {
            Duration::ZERO
        }
    }

    /// How often the screen redraws when nothing is animating: a few times
    /// a second while the pan runs, twice a second otherwise (the drift and
    /// the clock need no more).
    pub(super) fn tick(&self) -> Duration {
        if self.idle_for() >= waits().pan { Duration::from_millis(250) } else { Duration::from_millis(500) }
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
        let others = pictures.iter().filter(|picture| Some(**picture) != now_showing).count();
        if others == 0 {
            return None;
        }
        let at = turn % pictures.len();
        let pick = if Some(pictures[at]) == now_showing { pictures[(at + 1) % pictures.len()] } else { pictures[at] };
        Some(pick.clone())
    }
}
