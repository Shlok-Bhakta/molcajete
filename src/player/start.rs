//! The "Starting" card: what a video shows from the press that starts it
//! until mpv says it is playing.

use super::*;

/// How long the "Starting" card waits for mpv to say it is playing before it
/// gets out of the way anyway: a video that plays but never reports (its
/// control socket did not open) must not stay covered.
pub(super) const START_CARD_FOR: Duration = Duration::from_secs(20);
/// One turn of the spinner on the "Starting" card.
pub(super) const SPIN: Duration = Duration::from_millis(1100);

/// A video on its way, from the press that started it until mpv first
/// reports a position, and then while its card fades away.
pub struct Start {
    pub(super) since: Instant,
    /// The "Starting" card, over everything on a black backdrop.
    pub(super) card: Presence,
    /// mpv has said it is playing.
    playing: bool,
    /// B was pressed: the card says it is stopping until mpv has gone.
    pub(super) cancelled: bool,
}

impl Start {
    pub fn new(now: Instant) -> Start {
        Start { since: now, card: Presence::entering_at(motion::ENTER, motion::LEAVE, now), playing: false, cancelled: false }
    }

    /// Still waiting for mpv to play.
    pub fn waiting(&self) -> bool {
        !self.playing
    }

    /// mpv has reported its first position: the card goes.
    pub fn played(&mut self, now: Instant) {
        self.playing = true;
        self.card.hide_at(now);
    }

    /// The card gives up waiting after `START_CARD_FOR`; the start itself
    /// still waits for mpv.
    pub fn tick(&mut self, now: Instant) {
        if now.saturating_duration_since(self.since) >= START_CARD_FOR {
            self.card.hide_at(now);
        }
    }

    /// Nothing left to show: the card has faded away after mpv started.
    pub fn done_at(&self, now: Instant) -> bool {
        self.playing && self.card.gone_at(now)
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
