//! YouTube in the corner (youtube/small.rs): Y in YouTube, or its row in
//! quick settings, shrinks the video to a small picture below the clock, over
//! the home screen, a game or anything else, and it plays on there. It never
//! keeps the focus, so the controllers go to what is under it. Going back to
//! YouTube puts the video back in it.

use super::*;
use youtube::small::{Ask, ask};

/// How long the picture may take to come. None by then: nothing was playing.
const COMES_IN: Duration = Duration::from_millis(2500);
/// How long after it came YouTube may still be in front, on its way behind
/// the home screen. After that, being there means someone went back to it.
const SETTLE: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub(super) struct Small {
    /// When it was asked for, and whether YouTube was in front.
    asked: Option<(Instant, bool)>,
    /// When it came up, or was last asked to go back.
    since: Option<Instant>,
}

/// What to do about it at one look.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Nothing,
    /// It is up, and YouTube was in front of the TV: the home screen comes.
    ComeHome,
    /// It never came.
    GiveUp,
    /// Someone went back to YouTube.
    Back,
}

impl Small {
    fn step(&mut self, up: bool, youtube_in_front: bool, now: Instant) -> Step {
        if !up {
            self.since = None;
            if self.asked.is_some_and(|(at, _)| now.duration_since(at) >= COMES_IN) {
                self.asked = None;
                return Step::GiveUp;
            }
            return Step::Nothing;
        }
        let since = *self.since.get_or_insert(now);
        match self.asked.take() {
            Some((_, true)) => Step::ComeHome,
            _ if youtube_in_front && now.duration_since(since) >= SETTLE => {
                // Not again until it has had time to go.
                self.since = Some(now);
                Step::Back
            }
            _ => Step::Nothing,
        }
    }
}

impl Home {
    /// Whether there is a YouTube to shrink, in a session that places the
    /// picture.
    pub(super) fn can_shrink_youtube(&self) -> bool {
        desktop::offered() && self.screen.youtube_open()
    }

    /// Y in YouTube, and the row in quick settings.
    pub(super) fn shrink_youtube(&mut self, cx: &mut Context<Self>) {
        if self.screen.small || self.small.asked.is_some() || !self.can_shrink_youtube() {
            return;
        }
        match ask(Ask::Small) {
            Ok(()) => {
                sound::play(Sound::Select);
                // There is one corner.
                self.grow_video(false, cx);
                self.small.asked = Some((Instant::now(), self.screen.youtube_in_front()));
            }
            Err(error) => {
                eprintln!("molcajete: could not ask YouTube for its video in the corner: {error}");
                self.notify("YouTube stays as it is", "Close it and open it again to put it in the corner", RED);
            }
        }
    }

    /// The video back in YouTube, wherever that is.
    pub(super) fn grow_youtube(&mut self) {
        if let Err(error) = ask(Ask::Back) {
            eprintln!("molcajete: could not ask YouTube for its video back: {error}");
        }
    }

    /// With each change in the windows, and each tick.
    pub(super) fn sync_small(&mut self, cx: &mut Context<Self>) {
        match self.small.step(self.screen.small, self.screen.youtube_in_front(), Instant::now()) {
            Step::Nothing => {}
            // The desktop's other windows, there.
            Step::ComeHome if self.on_desktop() => windows::minimize(windows::Match::app(crate::youtube::APP_ID)),
            Step::ComeHome => self.come_home(cx),
            Step::GiveUp => self.notify("YouTube stays as it is", "Start a video first, then put it in the corner", LAVENDER),
            Step::Back => self.grow_youtube(),
        }
        // Over the picture, which is over the home screen.
        if (self.screen.small || self.screen.small_video) && self.quick.as_mut().is_some_and(|quick| !std::mem::replace(&mut quick.raised, true)) {
            self.sync_over(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_home_as_the_picture_comes_up() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut small = Small { asked: Some((start, true)), since: None };
        assert_eq!(small.step(false, true, at(300)), Step::Nothing);
        assert_eq!(small.step(true, true, at(500)), Step::ComeHome);
        // YouTube on its way behind the home screen, then left alone there.
        assert_eq!(small.step(true, true, at(600)), Step::Nothing);
        assert_eq!(small.step(true, false, at(90_000)), Step::Nothing);
        // Gone back to: asked once, then given time.
        assert_eq!(small.step(true, true, at(90_100)), Step::Back);
        assert_eq!(small.step(true, true, at(90_500)), Step::Nothing);
        assert_eq!(small.step(false, true, at(90_700)), Step::Nothing);
    }

    #[test]
    fn over_a_game_nothing_else_moves() {
        let start = Instant::now();
        let mut small = Small { asked: Some((start, false)), since: None };
        assert_eq!(small.step(true, false, start + SETTLE), Step::Nothing);
    }

    #[test]
    fn with_nothing_playing_it_says_so_once() {
        let start = Instant::now();
        let mut small = Small { asked: Some((start, true)), since: None };
        assert_eq!(small.step(false, true, start + COMES_IN), Step::GiveUp);
        assert_eq!(small.step(false, true, start + COMES_IN * 2), Step::Nothing);
        // One the browser put up by itself is left alone.
        assert_eq!(Small::default().step(true, false, start), Step::Nothing);
    }
}
