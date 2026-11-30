//! `MOLCAJETE_TIMING=1` prints how long things take (Jellyfin requests, the
//! details page filling in, slow frames) to stderr, for finding what makes
//! the screen feel slow. Off, it costs one cached check.

use std::{sync::OnceLock, time::Instant};

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("MOLCAJETE_TIMING").is_some_and(|value| !value.is_empty() && value != "0"))
}

/// Prints `what` with the time since the program started, when timing is on.
pub fn note(what: impl FnOnce() -> String) {
    if on() {
        eprintln!("timing {:>8.1} ms  {}", since_start(), what());
    }
}

fn since_start() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.
}

/// Milliseconds since `at`, for notes.
pub fn ms(at: Instant) -> f64 {
    at.elapsed().as_secs_f64() * 1000.
}

/// `MOLCAJETE_TIMING=frames` also notes every frame the home screen builds.
pub fn frames() -> bool {
    static FRAMES: OnceLock<bool> = OnceLock::new();
    *FRAMES.get_or_init(|| std::env::var_os("MOLCAJETE_TIMING").is_some_and(|value| value == "frames"))
}

/// Notes, when dropped, how long building the frame took and how long it
/// was since the one before.
pub struct Frame(Option<Instant>);

pub fn frame() -> Frame {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| note(|| "first frame".into()));
    Frame(frames().then(Instant::now))
}

impl Drop for Frame {
    fn drop(&mut self) {
        let Some(started) = self.0 else { return };
        use std::cell::Cell;
        thread_local!(static LAST: Cell<Option<Instant>> = const { Cell::new(None) });
        let gap = LAST.with(|last| last.replace(Some(started))).map(|last| (started - last).as_secs_f64() * 1000.);
        eprintln!("timing {:>8.1} ms  frame build {:.2} ms gap {:.1} ms", since_start(), ms(started), gap.unwrap_or(0.));
    }
}
