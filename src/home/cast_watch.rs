//! A phone's cast, from the moment it is asked for until YouTube's window
//! shows: if its YouTube (the helper, so its Chrome) ends before that, the
//! cast did not start, and the home screen says so instead of leaving
//! "opening" on screen.

use std::time::{Duration, Instant};

/// How long after the helper ends the window watcher is given to report a
/// window that did show: the two news travel separately.
const SETTLE: Duration = Duration::from_secs(2);

/// How a cast's YouTube ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ended {
    /// The helper exited, with this code (none if a signal ended it).
    Exit(Option<i32>),
    /// The shell to start it could not be started.
    NoShell,
}

#[derive(Default)]
pub struct CastWatch {
    casts: u64,
    waiting: Option<Waiting>,
}

/// The cast still waiting for its window.
struct Waiting {
    number: u64,
    /// No YouTube window is left from before: the next one seen is this
    /// cast's (a cast over a YouTube already open first closes that one).
    clear: bool,
    ended: Option<(Ended, Instant)>,
}

impl CastWatch {
    /// A cast asked for (`launch`) or a stop; returns its number. YouTube
    /// may already be open from before (`youtube_open`).
    pub fn start(&mut self, launch: bool, youtube_open: bool) -> u64 {
        self.casts += 1;
        let number = self.casts;
        self.waiting = launch.then_some(Waiting { number, clear: !youtube_open, ended: None });
        number
    }

    /// What the window watcher sees: once the old window is gone, a
    /// YouTube window is this cast's, and it started.
    pub fn screen(&mut self, youtube_open: bool) {
        let Some(waiting) = self.waiting.as_mut() else { return };
        if !youtube_open {
            waiting.clear = true;
        } else if waiting.clear {
            self.waiting = None;
        }
    }

    /// Cast number `number`'s YouTube ended, at `now`. An older cast's end
    /// (closed for a newer one) is no news.
    pub fn ended(&mut self, number: u64, ended: Ended, now: Instant) {
        if let Some(waiting) = self.waiting.as_mut().filter(|waiting| waiting.number == number && waiting.ended.is_none()) {
            waiting.ended = Some((ended, now));
        }
    }

    /// Why the cast did not start, once its YouTube has ended without a
    /// window and the watcher has had time to say otherwise; said once.
    pub fn did_not_start(&mut self, now: Instant) -> Option<&'static str> {
        let (ended, at) = self.waiting.as_ref()?.ended?;
        if now.saturating_duration_since(at) < SETTLE {
            return None;
        }
        self.waiting = None;
        Some(why(ended))
    }
}

/// In words (127 and 126 as from a shell: see youtube::run_helper).
fn why(ended: Ended) -> &'static str {
    match ended {
        Ended::NoShell => "It could not be started",
        Ended::Exit(Some(127)) => "Chrome is not installed",
        Ended::Exit(Some(126)) => "Chrome cannot run",
        Ended::Exit(_) => "It closed before it opened",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_youtube_that_ends_before_its_window_did_not_start() {
        let now = Instant::now();
        let mut watch = CastWatch::default();
        let cast = watch.start(true, false);
        watch.ended(cast, Ended::Exit(Some(1)), now);
        // The watcher gets its moment first.
        assert_eq!(watch.did_not_start(now + ms(500)), None);
        assert_eq!(watch.did_not_start(now + ms(2_000)), Some("It closed before it opened"));
        // Said once.
        assert_eq!(watch.did_not_start(now + ms(3_000)), None);
    }

    #[test]
    fn a_window_seen_before_or_after_the_end_is_a_cast_that_started() {
        let now = Instant::now();
        // The window first, then the end (closed by hand later): nothing.
        let mut watch = CastWatch::default();
        let cast = watch.start(true, false);
        watch.screen(true);
        watch.ended(cast, Ended::Exit(Some(0)), now);
        assert_eq!(watch.did_not_start(now + ms(5_000)), None);
        // The end first, its window's news just behind it: nothing either.
        let mut watch = CastWatch::default();
        let cast = watch.start(true, false);
        watch.ended(cast, Ended::Exit(Some(0)), now);
        watch.screen(true);
        assert_eq!(watch.did_not_start(now + ms(5_000)), None);
    }

    #[test]
    fn over_a_youtube_already_open_only_the_new_window_counts() {
        let now = Instant::now();
        let mut watch = CastWatch::default();
        let cast = watch.start(true, true);
        // The old window, still there while it closes: not this cast's.
        watch.screen(true);
        watch.screen(false);
        watch.ended(cast, Ended::Exit(Some(1)), now);
        assert_eq!(watch.did_not_start(now + ms(2_000)), Some("It closed before it opened"));
        // A new window after the old one went: started.
        let mut watch = CastWatch::default();
        let cast = watch.start(true, true);
        watch.screen(false);
        watch.screen(true);
        watch.ended(cast, Ended::Exit(Some(0)), now);
        assert_eq!(watch.did_not_start(now + ms(5_000)), None);
    }

    #[test]
    fn an_older_cast_or_a_stop_says_nothing() {
        let now = Instant::now();
        let mut watch = CastWatch::default();
        let old = watch.start(true, false);
        let new = watch.start(true, false);
        watch.ended(old, Ended::Exit(None), now);
        assert_eq!(watch.did_not_start(now + ms(5_000)), None);
        watch.start(false, false);
        watch.ended(new, Ended::Exit(Some(1)), now);
        assert_eq!(watch.did_not_start(now + ms(5_000)), None);
    }

    #[test]
    fn the_reasons() {
        assert_eq!(why(Ended::Exit(Some(127))), "Chrome is not installed");
        assert_eq!(why(Ended::Exit(Some(126))), "Chrome cannot run");
        assert_eq!(why(Ended::NoShell), "It could not be started");
    }
}
