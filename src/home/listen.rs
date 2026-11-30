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
        self.screen = snapshot;
        self.settle_opening();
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
        self.watch_game_from_home();
        self.keep_home();
        self.sync_pads();
        self.sync_browser(cx);
        // Not seen while away, nor on the update that brings the
        // home screen back: those changes go straight in place.
        self.place_running_games(!was_shown || !shown(&self.screen));
        cx.notify();
    }

    /// A press on a controller, `repeat` while a direction is held (input.rs).
    pub(super) fn on_pad(&mut self, nav: Nav, repeat: bool, cx: &mut Context<Self>) {
        self.repeating = repeat;
        // In the sleep timer's last minute, a press where it
        // can be seen only keeps the machine up, the home
        // button included.
        if (self.screen.home_in_front() || self.screen.player_in_front()) && self.snooze(cx) {
            return;
        }
        // The B presses that stopped a video (mashed while it was
        // slow to go) must not also back out of what is under it,
        // or cancel a video started right after.
        if self.back_guarded(nav) {
            return;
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
            // Steam has its own keyboard (Steam + X).
            if !self.screen.steam_in_front() {
                self.open_keyboard(cx);
            }
        } else if nav == Nav::HomeButton && self.home_in_front() {
            // Already home: the home button opens quick settings.
            self.toggle_quick(cx);
        } else if go_home {
            // A video mpv says is playing counts as in front even
            // before the watcher has seen it.
            let video = self.video_takes_presses(cx);
            if !self.screen.home_in_front() || video {
                launch(&windows::Match::app(windows::HOME_APP_ID).wlrctl("focus"));
                // Take the pads back now rather than at the next
                // look at the screen.
                self.handed_over = None;
                self.own_pads.store(true, Ordering::Relaxed);
                self.stay_home = Some(Instant::now() + STAY_HOME);
            }
            if video {
                self.player_behind(cx);
            }
        } else {
            let video = self.video_takes_presses(cx);
            let front = Front {
                home: self.home_in_front(),
                player: self.screen.player_in_front(),
                youtube: self.screen.youtube_in_front(),
            };
            match press_for(nav, front, video) {
                PressFor::Home => self.nav(nav, cx),
                PressFor::Video => self.player_nav(nav, cx),
                PressFor::Remote => self.remote(nav),
                PressFor::Nobody => {}
            }
        }
    }

    /// Twice a second (more often while the idle pan runs): moves the drift
    /// along, keeps the clock right, and says how long to the next tick and
    /// whether a pending update can restart the home screen now.
    pub(super) fn on_tick(&mut self, cx: &mut Context<Self>) -> (Duration, bool) {
        cx.notify();
        self.player_tick(cx);
        self.sleep_tick(cx);
        self.keep_home();
        self.sync_pads();
        self.sync_browser(cx);
        let every = self.tick();
        let restart = self.restart_pending
            // Not with Settings open: a picture being tried
            // would lose its way back.
            && self.settings.is_none()
            && self.quick.is_none()
            && self.screen.home_in_front()
            // Not while something just started is on its way:
            // the new copy would take the TV from it.
            && !windows::handoff_pending()
            && self.last_input.elapsed() >= RESTART_AFTER_IDLE
            && self.notice.as_ref().is_none_or(|notice| notice.since.elapsed() >= Duration::from_secs(3));
        (every, restart)
    }
}
