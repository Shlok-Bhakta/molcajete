//! A controller that goes away in the middle of being used: its battery ran
//! out, or it is out of reach. Many never say how full they are, and the
//! game just stops listening, so a notice says it. One put down goes to
//! sleep by itself after a while: nobody was using it, and nothing is said.

use std::{
    collections::HashSet,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Pressed this recently, it was in use.
const IN_USE: Duration = Duration::from_secs(90);
/// How long it has to come back before it is missed: a receiver that resets
/// is back at once.
const MISSED_AFTER: Duration = Duration::from_secs(3);
/// Controllers go away as the machine sleeps, and are back when they are
/// turned on: nothing to say for this long after it woke.
const WAKING: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Away {
    /// The real ones, by name: not what programs make (Steam's mirrors come
    /// and go with its games).
    real: HashSet<String>,
    went: Vec<(String, Instant)>,
    /// Now, and how long the machine has been up, sleep included, when last
    /// looked: `Instant` stops while it sleeps.
    looked: Option<(Instant, Duration)>,
    woke: Option<Instant>,
}

impl Away {
    /// One that is here, or back.
    pub fn came(&mut self, name: &str, real: bool) {
        if real {
            self.real.insert(name.to_string());
        }
        if let Some(at) = self.went.iter().position(|(gone, _)| gone == name) {
            self.went.remove(at);
        }
    }

    /// One that went, last pressed `pressed`.
    pub fn went(&mut self, name: &str, pressed: Option<Instant>, now: Instant, up: Duration) {
        self.look(now, up);
        let waking = self.woke.is_some_and(|woke| now.saturating_duration_since(woke) < WAKING);
        if !waking && self.real.contains(name) && pressed.is_some_and(|at| now.saturating_duration_since(at) < IN_USE) {
            self.went.push((name.to_string(), now));
        }
    }

    /// Whether one has been gone long enough to be missed: its name, once.
    pub fn missed(&mut self, now: Instant, up: Duration) -> Option<String> {
        self.look(now, up);
        let at = self.went.iter().position(|(_, went)| now.saturating_duration_since(*went) >= MISSED_AFTER)?;
        Some(self.went.remove(at).0)
    }

    /// Notices that the machine slept since the last look.
    fn look(&mut self, now: Instant, up: Duration) {
        if let Some((then, up_then)) = self.looked.replace((now, up))
            && up.saturating_sub(up_then) > now.saturating_duration_since(then) + Duration::from_secs(1)
        {
            self.woke = Some(now);
            self.went.clear();
        }
    }
}

/// The one `Nav::PadGone` is about.
static LAST: Mutex<String> = Mutex::new(String::new());

pub fn set_last(name: String) {
    *LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = name;
}

pub fn last() -> String {
    LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn with(name: &str) -> (Away, Instant) {
        let mut away = Away::default();
        away.came(name, true);
        (away, Instant::now())
    }

    #[test]
    fn one_in_use_is_missed_once_after_a_moment() {
        let (mut away, start) = with("Pad");
        away.went("Pad", Some(start), start + secs(5), secs(5));
        assert_eq!(away.missed(start + secs(6), secs(6)), None);
        assert_eq!(away.missed(start + secs(8), secs(8)), Some("Pad".into()));
        assert_eq!(away.missed(start + secs(9), secs(9)), None);
    }

    #[test]
    fn one_back_at_once_or_put_down_or_made_up_is_not() {
        let (mut away, start) = with("Pad");
        away.went("Pad", Some(start), start + secs(5), secs(5));
        away.came("Pad", true);
        away.went("Pad", Some(start), start + secs(600), secs(600));
        away.went("Pad", None, start + secs(600), secs(600));
        away.came("Microsoft X-Box 360 pad 0", false);
        away.went("Microsoft X-Box 360 pad 0", Some(start + secs(600)), start + secs(601), secs(601));
        assert_eq!(away.missed(start + secs(700), secs(700)), None);
    }

    #[test]
    fn one_gone_as_the_machine_slept_is_not() {
        let (mut away, start) = with("Pad");
        assert_eq!(away.missed(start, secs(10)), None);
        // Gone just before it slept, and another found gone as it woke: the
        // clock that stops says a second went by, the other an hour.
        away.went("Pad", Some(start), start + secs(1), secs(11));
        away.went("Pad", Some(start), start + secs(2), secs(3612));
        assert_eq!(away.missed(start + secs(20), secs(3630)), None);
        // In use again later, it is missed as before.
        away.went("Pad", Some(start + secs(60)), start + secs(61), secs(3671));
        assert_eq!(away.missed(start + secs(65), secs(3675)), Some("Pad".into()));
    }
}
