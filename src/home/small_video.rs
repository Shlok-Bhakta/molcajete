//! The home screen's own video in the corner: Y while it plays, or its row in
//! quick settings, shrinks it to the same small picture below the clock as
//! YouTube's (small.rs), over the home screen, a game or anything else, and it
//! plays on there and takes no presses. Its tile on the Home row (aside.rs)
//! goes back to it, or closes it.
//!
//! It stays the one mpv window it was. The session moves it (`console-mode`,
//! which presses a key of the compositor's), by the name a picture in picture
//! has, which it is given first: that is also how the window list is read
//! right (windows.rs), whatever moment it is looked at.

use super::*;

/// How long the window may take to be seen under its new name.
const RENAMED: Duration = Duration::from_millis(2500);

/// mpv's own title, as it has it when nobody sets one.
const OWN_TITLE: &str = "${?media-title:${media-title}}${!media-title:No file} - mpv";

/// Said when it does not work.
const STAYS: &str = "The video stays as it is";

/// Where the video is on its way to the corner, or back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Corner {
    /// Renamed. With `home`, the home screen comes as it shrinks: it was
    /// what was seen.
    Asked { at: Instant, home: bool },
    Shrinking { home: bool },
    There,
    /// To the whole screen again, and with `front` to the front.
    Growing { front: bool },
}

impl Corner {
    /// There, or on its way there.
    pub(super) fn small(self) -> bool {
        !matches!(self, Corner::Growing { .. })
    }
}

/// Where the session is asked to put its window.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Corner,
    Whole,
    /// The whole screen, behind the other windows: where one that waits is.
    Behind,
}

impl Place {
    /// What `console-mode` calls it.
    fn word(self) -> &'static str {
        match self {
            Place::Corner => "video-corner",
            Place::Whole => "video-whole",
            Place::Behind => "video-behind",
        }
    }
}

/// What to do about it at one look.
#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    Shrink { home: bool },
    GiveUp { home: bool },
}

fn step(corner: Option<Corner>, renamed: bool, now: Instant) -> Step {
    match corner {
        Some(Corner::Asked { home, .. }) if renamed => Step::Shrink { home },
        Some(Corner::Asked { at, home }) if now.saturating_duration_since(at) >= RENAMED => Step::GiveUp { home },
        _ => Step::Nothing,
    }
}

fn title(title: &str) {
    jellyfin::player_command(serde_json::json!(["set_property", "title", title]));
}

impl Home {
    /// Whether there is a video to shrink, in a session that can.
    pub(super) fn can_shrink_video(&self, cx: &gpui::App) -> bool {
        // A made-up playback, for screenshots, has no number.
        self.playback.is_some() && self.corner_here && self.player.is_some_and(|handle| handle.read(cx).is_ok_and(|view| !view.starting()))
    }

    /// Whether it is in the corner, or on its way there.
    pub(super) fn video_small(&self) -> bool {
        self.corner.is_some_and(Corner::small)
    }

    /// Y while it plays, and the row in quick settings.
    pub(super) fn shrink_video(&mut self, cx: &mut Context<Self>) {
        if self.corner.is_some() || !self.can_shrink_video(cx) {
            return;
        }
        sound::play(Sound::Select);
        // There is one corner.
        if self.screen.small {
            self.grow_youtube();
        }
        let home = self.screen.player_in_front();
        title(windows::SMALL);
        self.corner = Some(Corner::Asked { at: Instant::now(), home });
        self.player_behind(cx);
        self.put_aside(cx);
        self.sync_small_video(cx);
    }

    /// The whole screen again: seen, with `front`, else waiting behind what
    /// is.
    pub(super) fn grow_video(&mut self, front: bool, cx: &mut Context<Self>) {
        match self.corner {
            Some(Corner::There) => {}
            // On its way to wait, and wanted after all.
            Some(Corner::Growing { front: false }) if front => return self.corner = Some(Corner::Growing { front }),
            _ => return,
        }
        self.corner = Some(Corner::Growing { front });
        if !front {
            if self.aside.is_none() {
                self.put_aside(cx);
            }
            self.wait_from_now();
        }
        self.place_video(if front { Place::Whole } else { Place::Behind });
        cx.notify();
    }

    /// A click on it while it is small: back to the whole screen.
    pub(super) fn video_clicked(&mut self, cx: &mut Context<Self>) {
        if self.corner != Some(Corner::There) {
            return;
        }
        // It plays on once it is seen in front (`sync_aside`).
        self.stay_home = None;
        self.video_asked = Some(self.launches);
        self.grow_video(true, cx);
    }

    fn place_video(&self, place: Place) {
        let events = self.events.clone();
        desktop::place_video(place.word(), move |worked| {
            let _ = events.unbounded_send(Event::VideoPlaced { small: place == Place::Corner, worked });
        });
    }

    /// With each change in the windows, and each tick.
    pub(super) fn sync_small_video(&mut self, cx: &mut Context<Self>) {
        match step(self.corner, self.screen.small_video, Instant::now()) {
            Step::Nothing => {}
            Step::Shrink { home } => {
                self.corner = Some(Corner::Shrinking { home });
                self.place_video(Place::Corner);
            }
            Step::GiveUp { home } => self.video_stays(home, cx),
        }
    }

    /// `console-mode` has moved the window, or could not.
    pub(super) fn on_video_placed(&mut self, small: bool, worked: bool, cx: &mut Context<Self>) {
        match self.corner {
            Some(Corner::Shrinking { home }) if small && worked => {
                self.corner = Some(Corner::There);
                if self.aside.is_none() {
                    // Another was started over it meanwhile, to be seen.
                    self.grow_video(true, cx);
                } else if home && !self.on_desktop() {
                    // The focus is still the video's, which counts for
                    // nothing now: asked for by name.
                    windows::bring_forward(windows::Match::app(windows::HOME_APP_ID));
                    self.come_home(cx);
                }
            }
            Some(Corner::Shrinking { home }) if small => {
                // One from before it had a corner for this: not asked again.
                self.corner_here = false;
                self.video_stays(home, cx);
            }
            Some(Corner::Growing { front }) if !small => {
                title(OWN_TITLE);
                self.corner = None;
                // Its ten minutes to wait start now, however long it was
                // there.
                if let Some(aside) = &mut self.aside {
                    aside.since = Instant::now();
                }
                if front && jellyfin::player_open() {
                    windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn video_stays(&mut self, back: bool, cx: &mut Context<Self>) {
        title(OWN_TITLE);
        self.corner = None;
        if back {
            windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
            if let Some(handle) = self.player {
                let _ = handle.update(cx, |view, _, cx| {
                    view.say(STAYS);
                    cx.notify();
                });
            }
        } else {
            self.wait_from_now();
        }
        self.notify(STAYS, "It could not be put in the corner", LAVENDER);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_moved_once_the_window_list_has_its_new_name() {
        let start = Instant::now();
        let asked = Some(Corner::Asked { at: start, home: true });
        assert_eq!(step(asked, false, start + Duration::from_millis(100)), Step::Nothing);
        assert_eq!(step(asked, true, start + Duration::from_millis(120)), Step::Shrink { home: true });
        // Once.
        assert_eq!(step(Some(Corner::Shrinking { home: true }), true, start + RENAMED), Step::Nothing);
        assert_eq!(step(Some(Corner::There), true, start + RENAMED), Step::Nothing);
    }

    #[test]
    fn a_name_that_never_comes_leaves_it_where_it_was() {
        let start = Instant::now();
        let asked = Some(Corner::Asked { at: start, home: false });
        assert_eq!(step(asked, false, start + RENAMED), Step::GiveUp { home: false });
        assert_eq!(step(None, true, start + RENAMED), Step::Nothing);
    }
}
