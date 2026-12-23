//! What the home screen hears and does on its own: each new look at what is
//! on screen, each controller press, and its twice-a-second tick. Home::new
//! starts the loops that bring them here.

use super::*;

impl Home {
    /// The window watcher saw a change (windows.rs).
    pub(super) fn on_screen(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        // Coming back from a game or a video counts as input, so
        // the screen is not found dimmed (idle.rs).
        // Seen only with the home screen's own window in front,
        // not in a moment with no window in front at all.
        let shown = |snapshot: &Snapshot| snapshot.active.as_ref().is_some_and(|window| window.app_id == windows::HOME_APP_ID);
        let was_shown = shown(&self.screen);
        if !self.screen.home_in_front() && snapshot.home_in_front() {
            self.last_input = Instant::now();
            self.back_at.get_or_insert_with(Instant::now);
        }
        let player_was_in_front = self.screen.player_in_front();
        let late = snapshot.over_the_video(&self.screen).cloned();
        self.screen = snapshot;
        if let Some(late) = late
            && self.leave_behind(&late, cx)
        {
            return;
        }
        if let Some(window) = self.screen.active.as_ref().filter(|window| window.app_id != windows::HOME_APP_ID) {
            self.left = Some(window.clone());
        }
        // What was started from a search page is here.
        if !self.screen.home_in_front() && self.search_waits.take_if(|launch| *launch == self.launches).is_some() {
            self.put_search_away(cx);
        }
        // Something else came forward over quick settings (a phone's cast
        // opening YouTube): the panel goes rather than wait behind it, still
        // open on coming back and holding an update's restart meanwhile.
        // One opened over a game is there to stay: only what it was opened
        // over may be gone (its row to close it goes with it).
        if !self.screen.home_in_front() && !self.quick_over() {
            self.put_quick_away();
        }
        let small = self.screen.small || self.screen.small_video;
        windows::take_corner(small);
        if let Some(search) = &mut self.search {
            search.beside_video(small);
        }
        self.settle_quick_app();
        self.settle_opening();
        self.sync_sharp();
        crate::dial::RUNNING.store(self.screen.youtube_open(), Ordering::Relaxed);
        let player_in_front = self.screen.player_in_front();
        // Only a change in what the watcher sees moves the
        // controls: mpv's first report may already have put
        // them in front before the watcher noticed mpv.
        if player_in_front != player_was_in_front {
            crate::timing::note(|| format!("mpv {}", if player_in_front { "in front" } else { "no longer in front" }));
        }
        if let Some(handle) = self.player
            && player_in_front != player_was_in_front
        {
            let _ = handle.update(cx, |view, _, cx| {
                if view.in_front != player_in_front {
                    view.in_front = player_in_front;
                    // Coming to the front (mpv starting, or going
                    // back to it) shows the controls for a moment.
                    if player_in_front {
                        view.show();
                    }
                    cx.notify();
                }
            });
        }
        self.sync_aside(cx);
        self.watch_game_from_home(cx);
        // Back home: the spare opens again at once, not at the next tick.
        self.let_go_while_away(cx);
        self.keep_home();
        self.sync_pads();
        self.sync_browser(cx);
        self.sync_talking(cx);
        self.sync_small(cx);
        self.sync_small_video(cx);
        // Not seen while away, nor on the update that brings the
        // home screen back: those changes go straight in place.
        self.place_running_games(!was_shown || !shown(&self.screen));
        if !was_shown
            && shown(&self.screen)
            && let Some(left) = self.left.take()
        {
            self.focus_left(&left);
        }
        cx.notify();
    }

    /// A press on a controller, `repeat` while a direction is held (input.rs).
    pub(super) fn on_pad(&mut self, nav: Nav, repeat: bool, cx: &mut Context<Self>) {
        // Not a press: a pad went away (input.rs). Nothing to snooze.
        if nav == Nav::MouseOff {
            return self.set_mouse(false, cx);
        }
        if nav == Nav::PadGone {
            return self.pad_gone(cx);
        }
        self.buttons_used(cx);
        self.repeating = repeat;
        self.from_keys = false;
        // In the sleep timer's last minute, a press where it
        // can be seen only keeps the machine up, the home
        // button included. Anywhere else (a game, the browser),
        // where its warning cannot be seen, a press keeps the
        // machine up too, and still goes where it was going:
        // someone is playing, and is not to be put to sleep.
        let seen = self.screen.home_in_front() || self.screen.player_in_front();
        let snoozed = self.snooze(cx);
        if !goes_on_after_snooze(snoozed, seen) {
            return;
        }
        if nav == Nav::Wake {
            return self.touched(cx);
        }
        // Select + B, and while the controller is a mouse, the presses it
        // leaves for anything else.
        match while_mouse(nav, self.mouse_on()) {
            WhileMouse::Toggle => return self.set_mouse(!self.mouse_on(), cx),
            WhileMouse::Off => return self.set_mouse(false, cx),
            WhileMouse::Mouse => return,
            WhileMouse::GoesOn => {}
        }
        // The B presses that stopped a video (mashed while it was
        // slow to go) must not also back out of what is under it,
        // or cancel a video started right after.
        if self.back_guarded(nav) {
            return;
        }
        match nav {
            Nav::Volume { up } if self.quick_in_front() => return self.quick_volume(up, cx),
            Nav::Volume { up } => return self.step_volume(up, cx),
            Nav::Quick => return self.toggle_quick(cx),
            // The panel over a game takes the rest, but for what puts
            // something else in its place.
            Nav::Home | Nav::Keyboard if self.quick_over() => self.put_quick_away(),
            _ if self.quick_over() && self.quick_in_front() => return self.quick_nav(nav, cx),
            _ => {}
        }
        // Steam borrows the controllers while it is in front:
        // Big Picture and Steam games handle the home button
        // themselves. Select + Start always comes back.
        let go_home = match nav {
            Nav::Home => true,
            Nav::HomeButton => !self.screen.steam_in_front(),
            _ => false,
        };
        if nav == Nav::Keyboard {
            // Big Picture has its own keyboard. Over a game it is no use:
            // Steam's keyboard, which a game can open itself when a text
            // box is picked, typed nothing into a Proton game (Big Walk),
            // while keys from a keyboard, real or this one's, arrive.
            if !self.screen.steam_ui_in_front() {
                self.open_keyboard(cx);
            }
        } else if nav == Nav::HomeButton && self.home_in_front() {
            // Already home: the home button opens quick settings. Not while
            // an app just started is on its way, which would cover them
            // a moment later: it says what is coming instead. (X on the
            // tile stops waiting for it, as ever.)
            let opening = super::apps::opening_title(&self.opening, self.shelves.iter().flat_map(|shelf| &shelf.items));
            match opening.filter(|_| !self.quick_in_front()) {
                Some(title) => self.notify(format!("{title} is opening"), "X on its tile stops waiting for it", LAVENDER),
                None => self.toggle_quick(cx),
            }
        } else if go_home {
            let home_already = self.home_in_front() && !self.video_takes_presses(cx);
            self.come_home(cx);
            if home_already {
                self.back_to_start(cx);
            }
        } else {
            let video = self.video_takes_presses(cx);
            match press_for(nav, self.front(), video) {
                PressFor::Home if self.shelves_woken() => cx.notify(),
                PressFor::Home => self.nav(nav, cx),
                PressFor::Video => {
                    if let Some(handle) = self.player {
                        let _ = handle.update(cx, |view, _, _| view.buttons_used());
                    }
                    self.player_nav(nav, cx);
                }
                PressFor::Remote if nav == Nav::Details => self.shrink_youtube(cx),
                PressFor::Remote => self.remote(nav),
                PressFor::Nobody => {}
            }
        }
    }

    /// What is in front, for whose the presses are. On the desktop YouTube is
    /// a window for the pointer as any other, and an mpv may be someone's
    /// own, opened from a folder.
    pub(super) fn front(&self) -> Front {
        let desktop = self.on_desktop();
        Front {
            home: self.home_in_front(),
            player: self.screen.player_in_front() && (!desktop || jellyfin::player_open()),
            youtube: self.screen.youtube_in_front() && !desktop,
        }
    }

    /// Home asked for with the home screen already in front: out of whatever
    /// pages are open on it, to the start of the Home row.
    fn back_to_start(&mut self, cx: &mut Context<Self>) {
        self.last_input = Instant::now();
        if self.snooze(cx) || self.settings.as_ref().is_some_and(crate::settings::Settings::trying_picture) {
            return;
        }
        let open = self.quick_in_front() || self.settings.is_some() || self.requests.is_some() || self.detail.is_some() || self.search.is_some();
        if self.quick_in_front() {
            self.put_quick_away();
        }
        if let Some(page) = self.settings.as_mut() {
            page.leave();
        }
        if let Some(page) = self.requests.as_mut() {
            page.leave();
        }
        if let Some(page) = self.detail.as_mut() {
            page.close_now();
        }
        // The keyboard goes with it.
        self.put_search_away(cx);
        let before = (self.shelf, self.item[self.shelf]);
        (self.shelf, self.item[0]) = (0, 0);
        let moved = before != (0, 0);
        if moved {
            self.focus_moved(before, cx);
        }
        if open {
            sound::play(Sound::Back);
        } else if moved {
            sound::play(if before.0 != 0 { Sound::Shelf } else { Sound::Move });
        }
        cx.notify();
    }

    /// Brings the home screen forward over whatever is in front, which goes
    /// on behind it.
    pub(super) fn come_home(&mut self, cx: &mut Context<Self>) {
        // It waits minimized there: not in front, even with everything else
        // put away too and nothing having the focus.
        let desktop = self.on_desktop();
        self.leave_desktop(cx);
        self.tile_menu.close();
        // The mouse is no use at home: the controller moves the tiles.
        self.set_mouse(false, cx);
        // A video mpv says is playing counts as in front even
        // before the watcher has seen it.
        let video = self.video_takes_presses(cx);
        if desktop || !self.screen.home_in_front() || video {
            windows::bring_forward(windows::Match::app(windows::HOME_APP_ID));
            // Take the pads back now rather than at the next
            // look at the screen.
            self.handed_over = None;
            self.own_pads.store(true, Ordering::Relaxed);
            self.stay_home = Some(Instant::now() + STAY_HOME);
        }
        if video {
            if let Some(playback) = self.playback {
                self.hidden = Some((playback, false));
            }
            self.player_behind(cx);
            // One still starting waits once it has started.
            if !self.player.is_some_and(|handle| handle.read(cx).is_ok_and(PlayerView::starting)) {
                self.put_aside(cx);
            }
        }
    }

    /// Twice a second (more often while the idle pan runs): moves the drift
    /// along, keeps the clock right, and says how long to the next tick and
    /// whether a pending update can restart the home screen now.
    pub(super) fn on_tick(&mut self, cx: &mut Context<Self>) -> (Duration, bool) {
        if self.tick_draws() {
            cx.notify();
        }
        self.player_tick(cx);
        self.sync_aside(cx);
        self.sleep_tick(cx);
        self.expire_leftover_question();
        if self.closing_asked.take_if(|(_, at)| at.elapsed() >= quick::CONFIRM_TIME).is_some() {
            cx.notify();
        }
        self.keep_home();
        self.sync_pads();
        self.sync_browser(cx);
        self.sync_pointer();
        self.sync_rest(cx);
        self.sync_tv(cx);
        self.sync_sharp();
        self.sync_over(cx);
        self.sync_talking(cx);
        self.sync_told(cx);
        self.sync_desktop(cx);
        self.sync_small(cx);
        self.sync_small_video(cx);
        if let Some(phone) = crate::phones::newcomer() {
            self.notify(format!("{phone} is now a controller"), "Phones are under Settings, Controllers", LAVENDER);
        }
        let every = self.tick();
        self.let_go_while_away(cx);
        // A keyboard whose window went away (closed by the compositor) is
        // put away properly: its pads let go, and an update need not wait
        // for it.
        if let Some(handle) = self.keyboard
            && handle.update(cx, |_, _, _| ()).is_err()
        {
            self.keyboard = None;
            self.close_keyboard(cx);
        }
        let restart = self.restart_pending
            // Not with Settings open: a picture being tried
            // would lose its way back.
            && self.settings.is_none()
            // Nor with the Requests page open: a search or a server's key
            // being typed would be lost.
            && self.requests.is_none()
            // Quick settings only while it may still be in use (quick.rs).
            && !quick::holds_restart(self.quick.is_some(), self.last_input.elapsed())
            // Nor over a page someone is reading or typing into, nor while a
            // Jellyfin code is up to be typed on a phone: the new copy would
            // open on the shelves and lose it.
            && self.detail.is_none()
            && self.search.is_none()
            && self.keyboard.is_none()
            // Nor with the controller a mouse over an app, part way through
            // whatever it was clicking.
            && !self.mouse_on()
            && self.connect_code.is_none()
            // Nor with the sleep timer running, or its sleep waiting for a
            // video to stop: neither is kept across a restart, so the
            // machine would stay up.
            && self.sleep.left(Instant::now()).is_none()
            && self.sleep_after_stop.is_none()
            // Nor with a video still open behind the home screen (the home
            // button over it): its mpv ends with this copy, and the video,
            // with the last of its position, would be lost.
            && self.player.is_none()
            && self.playback.is_none()
            // Nor before the last one's final reports have gone (or been
            // waited on long enough).
            && self.reports_pending.is_none_or(|(_, until)| Instant::now() >= until)
            && self.screen.home_in_front()
            // Not while something just started is on its way:
            // the new copy would take the TV from it.
            && !windows::handoff_pending()
            // Nor while work started here is half done on a thread of its
            // own: a version swapped in, files going in or out of the
            // trash, something streamed starting (update::hold).
            && !crate::update::held()
            && self.last_input.elapsed() >= RESTART_AFTER_IDLE
            // (Known from before this copy: rest.rs.)
            && self.started.elapsed() >= RESTART_AFTER_IDLE
            && self.notice.as_ref().is_none_or(|notice| notice.since.elapsed() >= Duration::from_secs(3));
        (every, restart)
    }

    /// Out of sight for a while (a game, a video, an app): only the pictures
    /// the home screen will show on coming back keep their memory, in RAM
    /// and on the graphics card, which a game may want. The rest are read
    /// again if they are needed. Behind a game or an app, the spare mpv
    /// closes too, and opens again as soon as the home screen is back.
    fn let_go_while_away(&mut self, cx: &mut Context<Self>) {
        if self.screen.home_in_front() {
            if self.away.take().is_some_and(|(_, let_go)| let_go) {
                jellyfin::rest_spare_player(false);
            }
            return;
        }
        let (since, let_go) = self.away.get_or_insert_with(|| (Instant::now(), false));
        if !*let_go && since.elapsed() >= LET_GO_AWAY {
            *let_go = true;
            let gone = self.pictures.update(cx, |pictures, cx| pictures.keep_only_last_frame(cx));
            crate::timing::note(|| format!("away: let go of {} MB of pictures", gone / (1024 * 1024)));
            // Not behind a video of ours: it has no spare while it plays,
            // and its successor is wanted as soon as it ends.
            if !self.screen.player_in_front() {
                jellyfin::rest_spare_player(true);
            }
        }
    }
}

/// Whether a press in the sleep timer's last minute still does what it
/// does, once it has snoozed the timer (`snoozed`): not where the warning
/// can be seen (`seen`), where the press is only for that; yes elsewhere
/// (a game, the browser), where nobody knows of the warning. The pads'
/// presses and the on-screen keyboard's both go through here.
pub(super) fn goes_on_after_snooze(snoozed: bool, seen: bool) -> bool {
    !(snoozed && seen)
}

/// What a press does with the controller a mouse (Select + B) or not.
#[derive(Debug, PartialEq)]
enum WhileMouse {
    /// Select + B: the mouse on or off.
    Toggle,
    /// The home button: only puts the mouse away.
    Off,
    /// The mouse's own (input.rs has clicked with it): no further.
    Mouse,
    /// Everything with the mouse off; with it on, Select + Start (home,
    /// which puts the mouse away), Select + Y (the keyboard, likewise),
    /// Select + the home button (quick settings, likewise) and the volume.
    GoesOn,
}

fn while_mouse(nav: Nav, on: bool) -> WhileMouse {
    match nav {
        Nav::Mouse => WhileMouse::Toggle,
        _ if !on => WhileMouse::GoesOn,
        Nav::HomeButton => WhileMouse::Off,
        Nav::Home | Nav::Keyboard | Nav::Quick | Nav::Volume { .. } => WhileMouse::GoesOn,
        _ => WhileMouse::Mouse,
    }
}

/// Who a controller press is for, once the home button and the on-screen
/// keyboard have had theirs.
#[derive(Debug, PartialEq)]
enum PressFor {
    Home,
    Video,
    /// YouTube's: pressed as its remote's keys.
    Remote,
    Nobody,
}

/// What the window watcher sees in front.
#[derive(Clone, Copy, Default)]
pub(super) struct Front {
    pub home: bool,
    pub player: bool,
    pub youtube: bool,
}

/// `video` is whether this app's video is starting or known to be in front
/// (`Home::video_takes_presses`). It wins over the home screen, which the
/// window watcher can go on seeing in front for a second or more after A.
/// The home button only gets this far while Steam is in front: it is Steam's.
fn press_for(nav: Nav, front: Front, video: bool) -> PressFor {
    if nav == Nav::HomeButton {
        PressFor::Nobody
    } else if video {
        PressFor::Video
    } else if front.home {
        PressFor::Home
    } else if front.player {
        PressFor::Video
    } else if front.youtube {
        PressFor::Remote
    } else {
        PressFor::Nobody
    }
}

#[cfg(test)]
mod press_tests {
    use super::{Front, Nav, PressFor, press_for};

    #[test]
    fn a_press_in_the_last_minute_snoozes_and_only_where_it_shows_does_nothing_else() {
        use super::goes_on_after_snooze;
        // Not in the last minute: every press does what it does.
        assert!(goes_on_after_snooze(false, true));
        assert!(goes_on_after_snooze(false, false));
        // On the home screen or over a video, where the warning shows (an
        // on-screen keyboard key there included): it only snoozes.
        assert!(!goes_on_after_snooze(true, true));
        // In a game or the browser: it snoozes, and goes on to it.
        assert!(goes_on_after_snooze(true, false));
    }

    #[test]
    fn the_mouse_keeps_its_presses_and_lets_the_ways_out_through() {
        use super::{WhileMouse, while_mouse};
        // Select + B turns it on and off.
        assert_eq!(while_mouse(Nav::Mouse, false), WhileMouse::Toggle);
        assert_eq!(while_mouse(Nav::Mouse, true), WhileMouse::Toggle);
        // Off: every press goes where it always did.
        for nav in [Nav::Select, Nav::Back, Nav::Left, Nav::HomeButton, Nav::Secondary, Nav::Search] {
            assert_eq!(while_mouse(nav, false), WhileMouse::GoesOn, "{nav:?}");
        }
        // On: A, B and the sticks are the mouse's, not the screen's under it.
        for nav in [Nav::Select, Nav::Back, Nav::Left, Nav::Up, Nav::Secondary, Nav::Details, Nav::Search] {
            assert_eq!(while_mouse(nav, true), WhileMouse::Mouse, "{nav:?}");
        }
        // The home button puts it away; Select + Start and Select + Y go on.
        assert_eq!(while_mouse(Nav::HomeButton, true), WhileMouse::Off);
        assert_eq!(while_mouse(Nav::Home, true), WhileMouse::GoesOn);
        assert_eq!(while_mouse(Nav::Keyboard, true), WhileMouse::GoesOn);
    }

    const HOME: Front = Front { home: true, player: false, youtube: false };
    const PLAYER: Front = Front { home: false, player: true, youtube: false };
    const YOUTUBE: Front = Front { home: false, player: false, youtube: true };
    const GAME: Front = Front { home: false, player: false, youtube: false };

    #[test]
    fn presses_while_a_video_starts_never_reach_the_tiles() {
        // A pressed: the watcher still sees the home screen in front, and
        // will for a while. A second A, and B, are the video's.
        for nav in [Nav::Select, Nav::Back, Nav::Left, Nav::Details] {
            assert_eq!(press_for(nav, HOME, true), PressFor::Video, "{nav:?}");
        }
        // mpv in front.
        assert_eq!(press_for(Nav::Select, PLAYER, true), PressFor::Video);
        assert_eq!(press_for(Nav::Select, PLAYER, false), PressFor::Video);
    }

    #[test]
    fn the_home_screen_gets_its_presses_back_when_the_video_ends() {
        // The controls have closed (no video), and the home screen is back.
        assert_eq!(press_for(Nav::Select, HOME, false), PressFor::Home);
        // A game in front: not ours.
        assert_eq!(press_for(Nav::Select, GAME, false), PressFor::Nobody);
        assert_eq!(press_for(Nav::HomeButton, GAME, true), PressFor::Nobody);
    }

    #[test]
    fn youtube_in_front_takes_presses_as_its_remote() {
        for nav in [Nav::Select, Nav::Back, Nav::Up, Nav::Secondary] {
            assert_eq!(press_for(nav, YOUTUBE, false), PressFor::Remote, "{nav:?}");
        }
        // The home button is handled before this, and goes home.
        assert_eq!(press_for(Nav::HomeButton, YOUTUBE, false), PressFor::Nobody);
        // A Jellyfin video started over it is the video's.
        assert_eq!(press_for(Nav::Select, YOUTUBE, true), PressFor::Video);
    }
}
