//! A phone's cast, from the moment it is asked for until its YouTube (the
//! helper, so its Chrome) has had time to come up: if it ends sooner, the
//! cast did not start, and the home screen says so instead of leaving
//! "opening" on screen.

use std::time::Duration;

/// How long a YouTube must have run to count as started. One that cannot
/// start (no Chrome, or a Chrome that closes at once) ends within moments;
/// one that starts has its window up in a second or two.
const STARTING: Duration = Duration::from_secs(10);

/// How a cast's YouTube ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ended {
    /// The helper exited after running this long, with this code (none if a
    /// signal ended it).
    Exit(Duration, Option<i32>),
    /// The shell to start it could not be started.
    NoShell,
}

#[derive(Default)]
pub struct CastWatch {
    casts: u64,
    /// The cast whose YouTube is the one to watch.
    current: Option<u64>,
}

impl CastWatch {
    /// A cast asked for (`launch`) or a stop; returns its number.
    pub fn start(&mut self, launch: bool) -> u64 {
        self.casts += 1;
        self.current = launch.then_some(self.casts);
        self.casts
    }

    /// Whether a cast's YouTube is open or on its way (until it ends).
    pub fn waiting(&self) -> bool {
        self.current.is_some()
    }

    /// Cast number `number`'s YouTube ended: why it did not start, if it
    /// ended before it could have. An older cast's YouTube (closed for a
    /// newer one), or one after a stop, is no news.
    pub fn ended(&mut self, number: u64, ended: Ended) -> Option<&'static str> {
        if self.current != Some(number) {
            return None;
        }
        self.current = None;
        match ended {
            Ended::Exit(ran, _) if ran >= STARTING => None,
            _ => Some(why(ended)),
        }
    }
}

/// In words (127 and 126 as from a shell: see youtube::run_helper).
fn why(ended: Ended) -> &'static str {
    match ended {
        Ended::NoShell => "It could not be started",
        Ended::Exit(_, Some(127)) => "Chrome is not installed",
        Ended::Exit(_, Some(126)) => "Chrome cannot run",
        Ended::Exit(..) => "It closed before it opened",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn a_youtube_that_ends_at_once_did_not_start() {
        let mut watch = CastWatch::default();
        let cast = watch.start(true);
        assert_eq!(watch.ended(cast, Ended::Exit(secs(0), Some(1))), Some("It closed before it opened"));
        // Said once.
        assert_eq!(watch.ended(cast, Ended::Exit(secs(0), Some(1))), None);
        let cast = watch.start(true);
        assert_eq!(watch.ended(cast, Ended::Exit(secs(0), Some(127))), Some("Chrome is not installed"));
        let cast = watch.start(true);
        assert_eq!(watch.ended(cast, Ended::NoShell), Some("It could not be started"));
    }

    #[test]
    fn a_youtube_that_ran_a_while_started() {
        // Watched, then closed: just its end, however soon after a recast.
        let mut watch = CastWatch::default();
        let cast = watch.start(true);
        assert_eq!(watch.ended(cast, Ended::Exit(secs(40), Some(0))), None);
    }

    #[test]
    fn an_older_cast_or_a_stop_says_nothing() {
        let mut watch = CastWatch::default();
        let old = watch.start(true);
        let new = watch.start(true);
        // The old one closed (at once) for the new one.
        assert_eq!(watch.ended(old, Ended::Exit(secs(0), None)), None);
        watch.start(false);
        assert_eq!(watch.ended(new, Ended::Exit(secs(0), Some(1))), None);
    }

    #[test]
    fn the_reasons() {
        assert_eq!(why(Ended::Exit(secs(0), Some(126))), "Chrome cannot run");
        assert_eq!(why(Ended::Exit(secs(0), None)), "It closed before it opened");
    }

    #[test]
    fn a_cast_is_waited_on_until_its_youtube_ends() {
        let mut watch = CastWatch::default();
        assert!(!watch.waiting());
        let cast = watch.start(true);
        assert!(watch.waiting());
        assert_eq!(watch.ended(cast, Ended::Exit(secs(600), Some(0))), None);
        assert!(!watch.waiting());
        // A stop waits on nothing.
        watch.start(false);
        assert!(!watch.waiting());
    }
}
