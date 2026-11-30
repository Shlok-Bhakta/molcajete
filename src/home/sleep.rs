//! The sleep timer: after a set time the video stops (so Jellyfin keeps its
//! place) and the machine goes to sleep, which takes the TV's picture with
//! it. A minute before, a notice says so; any button then gives it
//! another quarter of an hour.

use std::time::{Duration, Instant};

/// The choices, in minutes; 0 is off.
pub const CHOICES: [u32; 7] = [0, 15, 30, 45, 60, 90, 120];
/// How long before the end the notice comes.
pub const WARN: Duration = Duration::from_secs(60);
/// What a button press in that last minute adds.
pub const SNOOZE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// The last minute has started: say so.
    Warn,
    /// Time is up: stop the video and sleep. The timer is off again.
    Sleep,
}

#[derive(Clone, Debug, Default)]
pub struct SleepTimer {
    ends: Option<Instant>,
    /// Which of `CHOICES` was picked last.
    choice: usize,
    warned: bool,
}

impl SleepTimer {
    /// Starts the timer at `CHOICES[choice]` from `now`, or turns it off.
    pub fn choose(&mut self, choice: usize, now: Instant) {
        self.choice = choice.min(CHOICES.len() - 1);
        self.warned = false;
        self.ends = match CHOICES[self.choice] {
            0 => None,
            minutes => Some(now + Duration::from_secs(u64::from(minutes) * 60)),
        };
    }

    /// For screenshots: ends `left` after `now`.
    pub fn set_left(&mut self, left: Duration, now: Instant) {
        self.choice = CHOICES.iter().position(|&m| u64::from(m) * 60 >= left.as_secs()).unwrap_or(CHOICES.len() - 1).max(1);
        self.warned = false;
        self.ends = Some(now + left);
    }

    pub fn choice(&self) -> usize {
        if self.ends.is_some() { self.choice } else { 0 }
    }

    pub fn left(&self, now: Instant) -> Option<Duration> {
        self.ends.map(|ends| ends.saturating_duration_since(now))
    }

    /// Whether the last minute's notice is up, so a press snoozes.
    pub fn warning(&self) -> bool {
        self.ends.is_some() && self.warned
    }

    /// A button pressed in the last minute: a quarter of an hour more.
    /// True when it did that, so the press does nothing else.
    pub fn snooze(&mut self, now: Instant) -> bool {
        if !self.warning() {
            return false;
        }
        self.ends = Some(now + SNOOZE);
        self.warned = false;
        true
    }

    /// Called a few times a second.
    pub fn tick(&mut self, now: Instant) -> Step {
        let Some(left) = self.left(now) else { return Step::Nothing };
        if left.is_zero() {
            self.ends = None;
            self.warned = false;
            return Step::Sleep;
        }
        if left <= WARN && !self.warned {
            self.warned = true;
            return Step::Warn;
        }
        Step::Nothing
    }
}

/// "24 min", "1 h 30 min", or "0:42" in the last minute.
pub fn left_words(left: Duration) -> String {
    let seconds = left.as_secs();
    if seconds < 60 {
        return format!("0:{seconds:02}");
    }
    // Rounded up: "1 min" until it really is under a minute.
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The words for a choice: "Off", "15 min", "1 h 30 min".
pub fn choice_words(choice: usize) -> String {
    match CHOICES[choice.min(CHOICES.len() - 1)] {
        0 => "Off".into(),
        minutes => left_words(Duration::from_secs(u64::from(minutes) * 60)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn off_does_nothing() {
        let now = Instant::now();
        let mut timer = SleepTimer::default();
        assert_eq!(timer.tick(now), Step::Nothing);
        assert_eq!(timer.left(now), None);
        timer.choose(2, now);
        timer.choose(0, now);
        assert_eq!(timer.tick(now + secs(3600)), Step::Nothing);
        assert_eq!(timer.choice(), 0);
    }

    #[test]
    fn warns_once_a_minute_before_then_sleeps_once() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        timer.choose(1, start); // 15 minutes
        assert_eq!(timer.left(start), Some(secs(900)));
        assert_eq!(timer.tick(start + secs(839)), Step::Nothing);
        assert_eq!(timer.tick(start + secs(840)), Step::Warn);
        assert!(timer.warning());
        assert_eq!(timer.tick(start + secs(841)), Step::Nothing);
        assert_eq!(timer.tick(start + secs(900)), Step::Sleep);
        // Off afterwards: waking up does not sleep again.
        assert_eq!(timer.tick(start + secs(901)), Step::Nothing);
        assert_eq!(timer.choice(), 0);
    }

    #[test]
    fn a_press_in_the_last_minute_gives_a_quarter_hour() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        timer.choose(1, start);
        // Before the warning a press is just a press.
        assert!(!timer.snooze(start + secs(100)));
        assert_eq!(timer.tick(start + secs(850)), Step::Warn);
        assert!(timer.snooze(start + secs(860)));
        assert!(!timer.warning());
        assert_eq!(timer.left(start + secs(860)), Some(SNOOZE));
        // And it warns again before the new end.
        assert_eq!(timer.tick(start + secs(860) + SNOOZE - secs(60)), Step::Warn);
    }

    #[test]
    fn choosing_again_starts_over() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        timer.choose(1, start);
        assert_eq!(timer.tick(start + secs(850)), Step::Warn);
        timer.choose(2, start + secs(850));
        assert!(!timer.warning());
        assert_eq!(timer.left(start + secs(850)), Some(secs(1800)));
    }

    #[test]
    fn words() {
        assert_eq!(left_words(secs(42)), "0:42");
        assert_eq!(left_words(secs(60)), "1 min");
        assert_eq!(left_words(secs(61)), "2 min");
        assert_eq!(left_words(secs(24 * 60)), "24 min");
        assert_eq!(left_words(secs(90 * 60)), "1 h 30 min");
        assert_eq!(left_words(secs(120 * 60)), "2 h");
        assert_eq!(choice_words(0), "Off");
        assert_eq!(choice_words(5), "1 h 30 min");
    }
}
