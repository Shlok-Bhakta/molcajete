//! A video left for something else: the home button over it, or an app that
//! came up in front. It waits, paused where it was, rather than playing on
//! unseen (it could be heard, nothing said what it was or how to stop it,
//! and at its end it counted as watched). Like an app that is still open it
//! has a tile at the front of the Home row: A goes back to it and it plays
//! on, X closes it. Left for longer it closes by itself, since Jellyfin
//! keeps the place and it holds memory a game may want.

use super::*;

/// How long it waits before it closes.
const WAITS: Duration = Duration::from_secs(10 * 60);

pub(super) struct Aside {
    playback: u64,
    media: jellyfin::Media,
    pub(super) since: Instant,
    /// It plays on once it is back: it was paused here, not by hand before.
    paused: bool,
}

#[derive(Debug, PartialEq)]
enum Step {
    Nothing,
    /// Something else is in front of it now.
    Leave,
    /// It is in front again.
    Back,
    Close,
}

/// What to do about the video now. `aside` is for how long it has been left,
/// `in_front` whether it is what is seen, and `elsewhere` whether something
/// else is: for a moment, as windows change over, neither may be. `small`: it
/// plays on in the corner (small_video.rs), or is on its way there or back.
fn step(aside: Option<Duration>, starting: bool, in_front: bool, elsewhere: bool, small: bool) -> Step {
    match aside {
        Some(_) if in_front => Step::Back,
        _ if small => Step::Nothing,
        None if !starting && !in_front && elsewhere => Step::Leave,
        Some(since) if since >= WAITS => Step::Close,
        _ => Step::Nothing,
    }
}

impl Home {
    /// Called whenever what is in front may have changed, and every tick.
    pub(super) fn sync_aside(&mut self, cx: &mut Context<Self>) {
        // A made-up playback, for screenshots, has no number.
        let Some((playback, handle)) = self.playback.zip(self.player) else {
            self.aside = None;
            return;
        };
        self.aside.take_if(|aside| aside.playback != playback);
        let Ok((starting, in_front)) = handle.read(cx).map(|view| (view.starting(), view.in_front)) else { return };
        // Out of the corner to wait, it may have the focus for a moment.
        let in_front = in_front && self.corner != Some(small_video::Corner::Growing { front: false });
        let elsewhere = !self.screen.player_in_front() && (self.screen.active.is_some() || windows::DESKTOP.load(Ordering::Relaxed));
        match step(self.aside.as_ref().map(|aside| aside.since.elapsed()), starting, in_front, elsewhere, self.corner.is_some()) {
            Step::Nothing => {}
            Step::Leave => self.put_aside(cx),
            Step::Back => {
                if self.aside.take().is_some_and(|aside| aside.paused) {
                    pause(false);
                }
                self.place_running_games(true);
            }
            Step::Close => self.close_aside(cx),
        }
    }

    /// An app or a game still on its way as the video was started, whose
    /// window (`late`) lands on it now: it stays behind, with its tile on
    /// the Home row, and the video plays on. Whether it was one.
    pub(super) fn leave_behind(&mut self, late: &windows::Window, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.player.filter(|_| self.video_asked == Some(self.launches) && !self.on_desktop() && self.corner.is_none()) else { return false };
        windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
        let name = self.shelves.iter().flat_map(|shelf| &shelf.items).find(|item| item.window.as_ref().is_some_and(|find| find.finds(late))).map(|item| item.title.clone());
        let name = name.or_else(|| Some(late.title.clone()).filter(|title| !title.is_empty())).unwrap_or_else(|| "An app".into());
        let _ = handle.update(cx, |view, _, cx| {
            view.say(format!("{name} is open, behind this"));
            view.show();
            cx.notify();
        });
        self.settle_opening();
        self.place_running_games(true);
        cx.notify();
        true
    }

    /// Something else is in front of the video, or is about to be: it waits,
    /// or plays on in the corner.
    pub(super) fn put_aside(&mut self, cx: &mut Context<Self>) {
        let small = self.corner.is_some();
        // One that waited plays on in the corner.
        if small && self.aside.is_some() {
            pause(false);
            self.place_running_games(!self.screen.home_in_front());
            return cx.notify();
        }
        let Some((playback, handle)) = self.playback.zip(self.player).filter(|_| self.aside.is_none()) else { return };
        let Ok((mut media, position, duration, was_paused)) = handle.read(cx).map(|view| (view.media.clone(), view.position, view.duration, view.paused)) else {
            return;
        };
        self.lend_pictures(&mut media);
        // None to lend (an episode started from its show's page): fetched.
        if let Some(session) = self.jellyfin.clone().filter(|_| media.tile.is_none() && media.art.tile.is_some()) {
            let (wanted, events) = (vec![media.clone()], self.events.clone());
            std::thread::spawn(move || browse::fetch_tiles(&session, wanted, &events, || true));
        }
        if duration > 0. {
            media.progress = Some((position / duration).clamp(0., 1.) as f32);
        }
        if was_paused == small {
            pause(!small);
        }
        self.aside = Some(Aside { playback, media, since: Instant::now(), paused: !was_paused && !small });
        self.place_running_games(!self.screen.home_in_front());
        cx.notify();
    }

    /// Out of the corner, to wait as one left for something else does.
    pub(super) fn wait_from_now(&mut self) {
        if let Some(aside) = &mut self.aside {
            pause(true);
            aside.paused = true;
            aside.since = Instant::now();
        }
    }

    /// The tile for the video that waits.
    pub(super) fn aside_tile(&self) -> Option<Item> {
        let mut media = self.aside.as_ref()?.media.clone();
        self.lend_pictures(&mut media);
        // What it is, without the time that was left when it started.
        let line = media.which().to_string();
        Some(Item { line, window: Some(windows::Match::app(jellyfin::PLAYER_APP_ID)), ..library::media_item(media) })
    }

    /// What was started from a page came without its pictures, read there
    /// apart: those of the tile that led to it.
    fn lend_pictures(&self, media: &mut jellyfin::Media) {
        let shelved = self.shelves.iter().flat_map(|shelf| &shelf.items).filter_map(|item| item.media.as_ref());
        for same in shelved.chain(self.detail.as_ref().map(Detail::opened)).filter(|same| same.id == media.id) {
            for (to, from) in [(&mut media.tile, &same.tile), (&mut media.hero, &same.hero)] {
                if to.is_none() {
                    to.clone_from(from);
                }
            }
        }
    }

    /// Pictures that arrived, if one is its tile's.
    pub(super) fn aside_picture(&mut self, pictures: &[browse::Picture]) {
        let Some(media) = self.aside.as_mut().map(|aside| &mut aside.media) else { return };
        if let Some(picture) = pictures.iter().find(|picture| picture.tile.is_some() && picture.id == media.id && picture.from == media.art.tile) {
            media.tile.clone_from(&picture.tile);
        }
    }

    /// Whether this tile is of the video that waits.
    pub(super) fn waits(&self, item: &Item) -> bool {
        item.media.as_ref().is_some_and(|media| self.waits_for(media))
    }

    fn waits_for(&self, media: &jellyfin::Media) -> bool {
        self.aside.as_ref().is_some_and(|aside| aside.media.id == media.id)
    }

    /// Plays `media`, or goes back to it if it is the one that waits.
    pub(super) fn play_or_go_back(&mut self, session: Session, media: jellyfin::Media, cx: &mut Context<Self>) {
        if !self.waits_for(&media) {
            return self.play(session, media, cx);
        }
        // It plays on once it is seen in front (`sync_aside`), asked for like
        // this also if it was paused by hand before.
        if let Some(aside) = &mut self.aside {
            aside.paused = true;
        }
        self.stay_home = None;
        self.video_asked = Some(self.launches);
        if self.corner.is_some() {
            return self.grow_video(true, cx);
        }
        windows::bring_forward(windows::Match::app(jellyfin::PLAYER_APP_ID));
    }

    /// To the video that waits, if one does.
    pub(super) fn go_back_to_video(&mut self, cx: &mut Context<Self>) {
        let video = self.aside.as_ref().map(|aside| aside.media.clone());
        if let (Some(session), Some(media)) = (self.jellyfin.clone(), video) {
            self.play_or_go_back(session, media, cx);
        }
    }

    /// X on its tile, or it waited long enough. What is in front stays.
    pub(super) fn close_aside(&mut self, cx: &mut Context<Self>) {
        jellyfin::stop_player();
        self.close_player(cx);
        self.place_running_games(!self.screen.home_in_front());
        cx.notify();
    }
}

fn pause(on: bool) {
    jellyfin::player_command(serde_json::json!(["set_property", "pause", on]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_waits_while_something_else_is_in_front() {
        // Playing, seen; and starting, with the home screen still up.
        assert_eq!(step(None, false, true, false, false), Step::Nothing);
        assert_eq!(step(None, true, false, true, false), Step::Nothing);
        // No window in front for a moment is nobody leaving.
        assert_eq!(step(None, false, false, false, false), Step::Nothing);
        assert_eq!(step(None, false, false, true, false), Step::Leave);
        // Left once, not again and again, until it is back.
        let left = Some(Duration::from_secs(5));
        assert_eq!(step(left, false, false, true, false), Step::Nothing);
        assert_eq!(step(left, false, true, false, false), Step::Back);
    }

    #[test]
    fn a_video_nobody_goes_back_to_closes() {
        assert_eq!(step(Some(WAITS), false, false, true, false), Step::Close);
        assert_eq!(step(Some(WAITS), false, true, false, false), Step::Back, "just in time");
    }

    #[test]
    fn one_in_the_corner_plays_on_until_it_is_gone_back_to() {
        assert_eq!(step(Some(WAITS), false, false, true, true), Step::Nothing);
        assert_eq!(step(None, false, false, true, true), Step::Nothing);
        assert_eq!(step(Some(WAITS), false, true, false, false), Step::Back);
    }
}
