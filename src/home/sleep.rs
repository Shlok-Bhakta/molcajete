//! The sleep timer: after a set time the video stops (so Jellyfin keeps its
//! place) and the machine goes to sleep, which takes the TV's picture with
//! it. A minute before, a notice says so; any button then gives it
//! another quarter of an hour. While a video plays it can end with that
//! instead: nothing plays after it, and the last minute starts. A machine whose settings don't allow sleep
//! (one that is always on, serving Jellyfin) turns the TV off instead, if it
//! runs one (tv.rs).

use std::time::{Duration, Instant};

/// The choices, in minutes; 0 is off.
pub const CHOICES: [u32; 7] = [0, 15, 30, 45, 60, 90, 120];
/// How long before the end the notice comes.
pub const WARN: Duration = Duration::from_secs(60);
/// What a button press in that last minute adds.
pub const SNOOZE: Duration = Duration::from_secs(15 * 60);
/// More time than this passing with the clock that counts sleep than with
/// the one that does not means the machine was asleep in between.
const SLEPT: Duration = Duration::from_secs(5);

/// What the timer does at its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ends {
    Sleep,
    /// The TV goes off, and the machine stays on.
    TvOff,
    /// Neither can be done here: there is no timer to set.
    Nothing,
}

impl Ends {
    /// `refused` is whether this machine's settings don't allow sleep, `tv`
    /// whether it runs a TV.
    pub fn when(refused: bool, tv: bool) -> Ends {
        match (refused, tv) {
            (false, _) => Ends::Sleep,
            (true, true) => Ends::TvOff,
            (true, false) => Ends::Nothing,
        }
    }
}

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
    /// When the last minute's notice went up.
    warned_at: Option<Instant>,
    /// When it last looked for a sleep (see `woke`), on both clocks.
    looked: Option<(Instant, Duration)>,
    /// Started because nobody was there (rest.rs), not by anyone: a press
    /// calls it off.
    alone: bool,
    /// The video playing, by what it is called ("episode").
    video: Option<&'static str>,
    /// It ends with that video, not at a time.
    after: bool,
}

impl SleepTimer {
    /// A video of this kind (Jellyfin's) starts, or goes on to the next.
    pub fn playing(&mut self, kind: &str) {
        self.video = Some(match kind {
            "Episode" => "episode",
            "Movie" => "movie",
            _ => "video",
        });
    }

    /// The video is closed: nothing to wait for any more.
    pub fn closed(&mut self) {
        self.video = None;
        self.after = false;
    }

    /// Whether it ends with the video playing.
    pub fn after_video(&self) -> bool {
        self.after && self.video.is_some()
    }

    /// How many choices the row has: off, the end of the video while one
    /// plays, then the times.
    pub fn count(&self) -> usize {
        CHOICES.len() + usize::from(self.video.is_some())
    }

    /// Which of them is picked.
    pub fn at(&self) -> usize {
        match (self.video.is_some(), self.choice()) {
            _ if self.after_video() => 1,
            (true, choice) if choice > 0 => choice + 1,
            (_, choice) => choice,
        }
    }

    /// Picks the one at `at`.
    pub fn pick(&mut self, at: usize, now: Instant) {
        match (self.video.is_some(), at) {
            (true, 1) => {
                self.choose(0, now);
                self.after = true;
            }
            (true, at) => self.choose(at.saturating_sub(1), now),
            (false, at) => self.choose(at, now),
        }
    }

    /// The words for the one picked: "Off", "After this episode", "15 min".
    pub fn words(&self) -> String {
        match self.video.filter(|_| self.after) {
            Some(video) => format!("After this {video}"),
            // The last minute, with nobody here or after a video.
            None if self.ends.is_some() && self.choice == 0 => "In a minute".into(),
            None => choice_words(self.choice()),
        }
    }

    /// Starts the timer at `CHOICES[choice]` from `now`, or turns it off.
    pub fn choose(&mut self, choice: usize, now: Instant) {
        self.choice = choice.min(CHOICES.len() - 1);
        self.alone = false;
        self.after = false;
        self.warned = false;
        self.warned_at = None;
        // A sleep before this does not count against it.
        self.looked = None;
        self.ends = match CHOICES[self.choice] {
            0 => None,
            minutes => Some(now + Duration::from_secs(u64::from(minutes) * 60)),
        };
    }

    /// For screenshots: ends `left` after `now`.
    pub fn set_left(&mut self, left: Duration, now: Instant) {
        self.choice = CHOICES.iter().position(|&m| u64::from(m) * 60 >= left.as_secs()).unwrap_or(CHOICES.len() - 1).max(1);
        self.warned = false;
        self.warned_at = None;
        self.looked = None;
        self.ends = Some(now + left);
    }

    /// Nobody has been there for long enough, or the video it was to end
    /// with has: the last minute, now.
    pub fn leave(&mut self, now: Instant) {
        self.choose(0, now);
        self.ends = Some(now + WARN);
        self.alone = true;
    }

    /// Whether it runs because nobody was there.
    pub fn left_alone(&self) -> bool {
        self.ends.is_some() && self.alone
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

    /// Whether a controller button was pressed (`pressed`: any button,
    /// shoulders and triggers too, which move nothing on the home screen and
    /// so never reach `snooze` from a press) since the notice went up.
    pub fn pressed_since_warning(&self, pressed: Option<Instant>) -> bool {
        self.warning() && self.warned_at.zip(pressed).is_some_and(|(warned, pressed)| pressed > warned)
    }

    /// A button pressed in the last minute: a quarter of an hour more, or
    /// off again where it ran because nobody was there. True when it did
    /// that, so the press does nothing else.
    pub fn snooze(&mut self, now: Instant) -> bool {
        if !self.warning() {
            return false;
        }
        self.ends = (!self.alone).then_some(now + SNOOZE);
        self.warned = false;
        self.warned_at = None;
        true
    }

    /// Called before each `tick` with the time since the machine started,
    /// sleep included (`since_boot`). `Instant` stops while the machine
    /// sleeps, so after "Sleep now" or the Power page put it to sleep, the
    /// time the timer had left would carry on after waking and send it
    /// back to sleep later. A machine that slept has its timer off. When it
    /// slept since the last look, timer or not: that look's `since_boot`,
    /// from before the sleep.
    pub fn woke(&mut self, now: Instant, since_boot: Duration) -> Option<Duration> {
        let (then, boot_then) = self.looked.replace((now, since_boot))?;
        if since_boot.saturating_sub(boot_then) <= now.saturating_duration_since(then) + SLEPT {
            return None;
        }
        self.ends = None;
        self.after = false;
        self.warned = false;
        self.warned_at = None;
        Some(boot_then)
    }

    /// Called a few times a second.
    pub fn tick(&mut self, now: Instant) -> Step {
        let Some(left) = self.left(now) else { return Step::Nothing };
        if left.is_zero() {
            self.ends = None;
            self.warned = false;
            self.warned_at = None;
            return Step::Sleep;
        }
        if left <= WARN && !self.warned {
            self.warned = true;
            self.warned_at = Some(now);
            return Step::Warn;
        }
        Step::Nothing
    }
}

/// Whether something stamped `stamp` (`since_boot`) came before a sleep
/// whose last look before it was at `asleep` (`SleepTimer::woke`): in the
/// same moment, as "Going to sleep" is, or earlier. Anything after came at
/// least the sleep, which is longer than `SLEPT`, later.
pub fn from_before(stamp: Duration, asleep: Duration) -> bool {
    stamp < asleep + SLEPT
}

/// The time since the machine started, sleep included (CLOCK_BOOTTIME).
pub fn since_boot() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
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

    #[test]
    fn a_machine_that_may_not_sleep_turns_its_tv_off() {
        assert_eq!(Ends::when(false, false), Ends::Sleep);
        assert_eq!(Ends::when(false, true), Ends::Sleep);
        assert_eq!(Ends::when(true, true), Ends::TvOff);
        assert_eq!(Ends::when(true, false), Ends::Nothing);
    }

    #[test]
    fn any_press_after_the_notice_counts_and_none_before() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        timer.set_left(secs(90), start);
        // Before the notice: nothing to snooze.
        assert!(!timer.pressed_since_warning(Some(start + secs(10))));
        assert_eq!(timer.tick(start + secs(40)), Step::Warn);
        // A press from before the notice went up does not count; one after does.
        assert!(!timer.pressed_since_warning(Some(start + secs(39))));
        assert!(!timer.pressed_since_warning(None));
        assert!(timer.pressed_since_warning(Some(start + secs(41))));
        assert!(timer.snooze(start + secs(41)));
        assert!(!timer.pressed_since_warning(Some(start + secs(42))));
    }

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
    fn sleeping_another_way_turns_it_off() {
        let start = Instant::now();
        let boot = secs(1000);
        let mut timer = SleepTimer::default();
        timer.choose(4, start); // an hour
        assert_eq!(timer.woke(start, boot), None);
        // Half a second later on both clocks: still on.
        assert_eq!(timer.woke(start + Duration::from_millis(500), boot + Duration::from_millis(500)), None);
        assert_eq!(timer.left(start + secs(1)), Some(secs(3599)));
        // Ten minutes in, Sleep now: the machine sleeps the night. The
        // clock that counts sleep moved on eight hours more.
        let woke = start + secs(600);
        assert_eq!(timer.woke(woke, boot + secs(600 + 8 * 3600)), Some(boot + Duration::from_millis(500)));
        assert_eq!(timer.left(woke), None);
        assert_eq!(timer.tick(woke + secs(3000)), Step::Nothing);
        assert_eq!(timer.choice(), 0);
        // Set again after waking, it runs as usual.
        timer.choose(1, woke);
        timer.woke(woke + secs(1), boot + secs(600 + 8 * 3600 + 1));
        assert_eq!(timer.left(woke + secs(1)), Some(secs(899)));
        // Set after waking but before the first look since: it stays on.
        let mut timer = SleepTimer::default();
        timer.woke(start, boot);
        timer.choose(1, start + secs(600));
        timer.woke(start + secs(600), boot + secs(600 + 8 * 3600));
        assert_eq!(timer.left(start + secs(600)), Some(secs(900)));
        assert!(since_boot() > Duration::ZERO);
    }

    #[test]
    fn a_sleep_is_seen_with_no_timer_too() {
        // The home screen counts waking as someone being there (home.rs).
        let start = Instant::now();
        let boot = secs(1000);
        let mut timer = SleepTimer::default();
        assert_eq!(timer.woke(start, boot), None, "nothing to compare with yet");
        assert_eq!(timer.woke(start + secs(1), boot + secs(1)), None);
        // A slow tick (a busy second or two) is not a sleep.
        assert_eq!(timer.woke(start + secs(4), boot + secs(4) + SLEPT), None);
        let asleep = timer.woke(start + secs(5), boot + secs(4 * 3600)).expect("slept");
        assert_eq!(asleep, boot + secs(4) + SLEPT);
        // Once, not on every look after.
        assert_eq!(timer.woke(start + secs(6), boot + secs(4 * 3600 + 1)), None);
        // "Going to sleep", put up just after that last look, is from before
        // the sleep; news that came in on waking is not.
        assert!(from_before(asleep + Duration::from_millis(20), asleep));
        assert!(from_before(asleep - secs(3), asleep));
        assert!(!from_before(boot + secs(4 * 3600) - Duration::from_millis(5), asleep));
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

    #[test]
    fn it_can_end_with_the_video_playing() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        // Nothing playing: the times alone.
        assert_eq!((timer.count(), timer.at()), (CHOICES.len(), 0));
        timer.pick(1, start);
        assert_eq!((timer.words().as_str(), timer.at(), timer.after_video()), ("15 min", 1, false));
        // An episode: its end comes first, and what was picked stays.
        timer.playing("Episode");
        assert_eq!((timer.count(), timer.at(), timer.words().as_str()), (CHOICES.len() + 1, 2, "15 min"));
        timer.pick(1, start);
        assert_eq!((timer.words().as_str(), timer.at(), timer.after_video()), ("After this episode", 1, true));
        assert_eq!((timer.left(start), timer.tick(start + secs(9000))), (None, Step::Nothing));
        // Another started by hand is what it ends with then.
        timer.playing("Movie");
        assert!(timer.after_video() && timer.words() == "After this movie");
        for (at, minutes) in CHOICES.iter().enumerate().skip(1) {
            timer.pick(at + 1, start);
            assert_eq!((timer.left(start), timer.at(), timer.after_video()), (Some(secs(u64::from(*minutes) * 60)), at + 1, false));
        }
        timer.pick(0, start);
        assert_eq!((timer.left(start), timer.at(), timer.words().as_str()), (None, 0, "Off"));
        // Closed by hand: called off, and not on again with the next one.
        timer.pick(1, start);
        timer.closed();
        assert!(!timer.after_video() && timer.at() == 0);
        timer.playing("Episode");
        assert!(!timer.after_video());
        // Over: the last minute, which a press calls off.
        timer.pick(1, start);
        timer.closed();
        timer.leave(start);
        assert_eq!(timer.tick(start), Step::Warn);
        assert!(timer.snooze(start + secs(9)));
        assert_eq!(timer.left(start + secs(9)), None);
    }

    #[test]
    fn a_press_calls_it_off_when_it_ran_because_nobody_was_there() {
        let start = Instant::now();
        let mut timer = SleepTimer::default();
        timer.leave(start);
        assert!(timer.left_alone() && timer.choice() == 0 && timer.words() == "In a minute");
        assert_eq!(timer.tick(start), Step::Warn);
        assert!(timer.snooze(start + secs(5)));
        assert_eq!((timer.left(start + secs(5)), timer.left_alone()), (None, false));
        // Nobody there: it goes off. One set by hand after is its own.
        timer.leave(start);
        assert_eq!(timer.tick(start + secs(60)), Step::Sleep);
        timer.choose(1, start);
        assert!(!timer.left_alone());
        assert!(timer.tick(start + secs(850)) == Step::Warn && timer.snooze(start + secs(850)));
        assert_eq!(timer.left(start + secs(850)), Some(SNOOZE));
    }
}
