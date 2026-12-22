//! The "Starting" card: what a video shows from the press that starts it
//! until mpv says it is playing.

use super::*;

/// How long the "Starting" card waits for mpv to say it is playing before it
/// gets out of the way anyway: a video that plays but never reports (its
/// control socket did not open) must not stay covered.
pub(super) const START_CARD_FOR: Duration = Duration::from_secs(20);
/// A press of A so soon after the first picture was made before it came.
const JUST_PLAYED: Duration = Duration::from_millis(500);
/// A video still starting after this long is probably a slow stream, and the
/// card says so.
const SLOW_AFTER: Duration = Duration::from_secs(8);
/// Most videos play within a fifth of a second. The card is only black until
/// then: words that came and went that fast would be a flicker.
const WORDS_AFTER: Duration = Duration::from_millis(350);
/// One turn of the spinner on the "Starting" card.
pub(super) const SPIN: Duration = Duration::from_millis(1100);

/// A video on its way, from the press that started it until mpv first
/// reports a position, and then while its card fades away.
pub struct Start {
    pub(super) since: Instant,
    /// The "Starting" card, over everything on a black backdrop.
    pub(super) card: Presence,
    /// mpv has said it is opening the video, so it will also say when it
    /// plays, or that it could not.
    opening: bool,
    /// When mpv said it was playing.
    playing: Option<Instant>,
    /// B was pressed: the card says it is stopping until mpv has gone.
    pub(super) cancelled: bool,
}

impl Start {
    pub fn new(now: Instant) -> Start {
        Start { since: now, card: Presence::entering_at(motion::ENTER, motion::LEAVE, now), opening: false, playing: None, cancelled: false }
    }

    /// Still waiting for mpv to play.
    pub fn waiting(&self) -> bool {
        self.playing.is_none()
    }

    /// mpv is at work on it: the card stays until it plays. (It went after
    /// `START_CARD_FOR`, and a slow stream left a black screen.)
    pub fn opening(&mut self) {
        self.opening = true;
    }

    /// How much of the card's words and spinner is there, 0 to 1.
    pub(super) fn words_at(&self, now: Instant) -> f32 {
        // None that weren't there already come in while the card goes.
        let late = self.playing.unwrap_or(now).saturating_duration_since(self.since).saturating_sub(WORDS_AFTER);
        (late.as_secs_f32() / motion::ENTER.as_secs_f32()).min(1.)
    }

    /// Taking long enough for a word about it.
    pub(super) fn slow_at(&self, now: Instant) -> bool {
        !self.cancelled && now.saturating_duration_since(self.since) >= SLOW_AFTER
    }

    pub(super) fn just_played(&self, now: Instant) -> bool {
        self.playing.is_some_and(|at| now.saturating_duration_since(at) < JUST_PLAYED)
    }

    /// mpv has reported its first position: the card goes.
    pub fn played(&mut self, now: Instant) {
        self.playing.get_or_insert(now);
        self.card.hide_at(now);
    }

    /// With nothing heard from mpv the card gives up waiting after
    /// `START_CARD_FOR`; the start itself still waits for it.
    pub fn tick(&mut self, now: Instant) {
        if !self.opening && now.saturating_duration_since(self.since) >= START_CARD_FOR {
            self.card.hide_at(now);
        }
    }

    /// Nothing left to show: the card has faded away after mpv started.
    pub fn done_at(&self, now: Instant) -> bool {
        self.playing.is_some() && self.card.gone_at(now)
    }
}

/// What a press does while a video is starting. Never anything on the home
/// screen: a second A must not start the video over.
#[derive(Debug, PartialEq)]
pub enum StartPress {
    /// B: give up on this video.
    Cancel,
    Ignore,
}

pub fn start_press(start: &Start, nav: Nav) -> StartPress {
    if nav == Nav::Back && !start.cancelled { StartPress::Cancel } else { StartPress::Ignore }
}
