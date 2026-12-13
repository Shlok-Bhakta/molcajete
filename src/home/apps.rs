//! Opening apps and games from the home screen and following them: the
//! controllers handed over, the tile marked as opening until its window
//! comes, running games kept on the Home row, and the TV taken back when
//! nothing is left in front.

use super::*;

impl Home {
    /// Lets the app being opened have the controllers. It must not get the
    /// press that opened it, so input.rs lets go once that press is over.
    ///
    /// YouTube is the exception: it never reads the pads itself (the home
    /// screen presses its remote's keys), so they stay grabbed; let go, its
    /// Chrome would see them too while it opens.
    pub(super) fn hand_over(&mut self, find: Option<&windows::Match>) {
        windows::handing_over();
        // Numbered, so a late answer about an older launch leaves this
        // handoff alone (`launch_app`).
        self.launches += 1;
        self.stay_home = None;
        self.leave_steam = None;
        self.game_from_home = None;
        if find.is_some_and(|find| find.app_id == youtube::APP_ID) {
            self.handed_over = None;
        } else {
            self.handed_over = Some(Instant::now());
            self.own_pads.store(false, Ordering::Relaxed);
        }
    }

    /// The controllers are the home screen's while it (or its video player,
    /// or YouTube, which they drive as a remote) is in front, and everyone
    /// else's otherwise.
    pub(super) fn sync_pads(&self) {
        let ours = self.screen.home_in_front() || self.screen.player_in_front() || self.screen.youtube_in_front();
        let handing = self.handed_over.is_some_and(|at| at.elapsed() < HAND_OVER);
        self.own_pads.store(ours && !handing, Ordering::Relaxed);
    }

    /// Puts the home screen back in front if something else (Steam, mostly)
    /// has pulled itself forward since the home screen was asked for (see
    /// `STAY_HOME`). Its own video player is left alone.
    pub(super) fn keep_home(&mut self) {
        let now = Instant::now();
        self.stay_home = self.stay_home.filter(|&until| now < until);
        self.leave_steam = self.leave_steam.filter(|&until| now < until);
        let big_picture = self.screen.active.as_ref().is_some_and(|window| window.app_id == "steamwebhelper");
        let away = !self.screen.home_in_front() && !self.screen.player_in_front();
        // A video B stopped can still take the focus as it goes (its window
        // was only just opening): the home screen takes it back.
        let video_back = self.screen.player_in_front() && self.leaving_video();
        if video_back || (away && (self.stay_home.is_some() || (self.leave_steam.is_some() && big_picture))) {
            windows::bring_forward(windows::Match::app(windows::HOME_APP_ID));
        }
    }

    /// A game started from here that ends (quit from its own menu, say)
    /// should leave the person where they started it, not in Big Picture.
    pub(super) fn watch_game_from_home(&mut self) {
        let Some((game, seen)) = &mut self.game_from_home else { return };
        if self.screen.windows.iter().any(|window| game.finds(window)) {
            *seen = true;
        } else if *seen {
            self.game_from_home = None;
            self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
        }
    }

    /// Running Steam games get tiles at the front of the first shelf, so they
    /// can be returned to or closed even though games live in Big Picture.
    pub(super) fn place_running_games(&mut self, unseen: bool) {
        let name = |id: &str| {
            let mut games = self.shelves.iter().flat_map(|shelf| &shelf.items).filter_map(|item| item.game.as_ref());
            games.find(|game| game.id == id).map(|game| game.name.clone())
        };
        let running: Vec<Item> = self.screen.windows.iter().filter_map(|window| library::running_game(window, name)).collect();
        let shelf = &mut self.shelves[0];
        let focused_title = shelf.items.get(self.item[0]).map(|item| item.title.clone());
        let before = shelf.items.iter().take_while(|item| item.is_running_game).count();
        shelf.items.retain(|item| !item.is_running_game);
        let after = running.len();
        // Downloads make way for a game (requests/giving_way.rs).
        crate::requests::giving_way::games_running(after > 0);
        for (index, mut game) in running.into_iter().enumerate() {
            game.is_running_game = true;
            shelf.items.insert(index, game);
        }
        // The other tiles slide over for them rather than jumping. Behind a
        // game nobody sees them slide, and the slide would only start on the
        // first frame back: there they are put straight in place.
        self.ribbon.shift(0, before, after as isize - before as isize, Instant::now());
        // Keep the focus on the same tile when tiles appear or disappear.
        self.item[0] = focused_title
            .and_then(|title| shelf.items.iter().position(|item| item.title == title))
            .unwrap_or(0)
            .min(shelf.items.len().saturating_sub(1));
        if unseen && after != before {
            self.ribbon.settle(self.shelf, self.item[self.shelf], self.shelves[self.shelf].items.len());
        }
    }

    /// Starts a game or an app, or brings it back to the front when it is
    /// already running.
    pub(super) fn open_item(&mut self, item: &Item) {
        match &item.window {
            Some(find) if self.running(item) => {
                self.hand_over(Some(find));
                self.game_from_home = find.app_id.starts_with("steam_app_").then(|| (find.clone(), false));
                windows::bring_forward(find.front(&self.screen.windows))
            }
            // Already on its way: a second press would start it twice. So
            // is YouTube while a phone's cast is opening it.
            _ if self.opening_now(item) => {}
            _ if item.window.as_ref().is_some_and(|find| find.app_id == youtube::APP_ID) && self.cast_watch.waiting() => {}
            _ if !item.command.is_empty() => {
                // Only an app with a window to wait for (not, say, Steam's
                // downloads page) is shown as opening.
                if let Some(find) = &item.window {
                    self.opening.retain(|(_, _, at)| at.elapsed() < OPENING_WAIT);
                    self.opening.push((find.clone(), item.command.clone(), Instant::now()));
                }
                self.hand_over(item.window.as_ref());
                self.game_from_home =
                    item.window.clone().filter(|find| find.app_id.starts_with("steam_app_")).map(|find| (find, false));
                self.launch_app(item);
            }
            _ => {}
        }
    }

    /// Starts an app, and says so if its program is not there: the shell
    /// that runs it ends at once with 127 (not found) or 126 (cannot run).
    /// Without that, the tile only showed "opening" for a while and gave up.
    pub(super) fn launch_app(&mut self, item: &Item) {
        if crate::dry_launch() {
            return launch(&item.command);
        }
        // The handoff just made for it (`hand_over`).
        let (number, events, title, command) = (self.launches, self.events.clone(), item.title.clone(), item.command.clone());
        let window = item.window.clone();
        match std::process::Command::new("sh").arg("-c").arg(&item.command).spawn() {
            Ok(mut child) => {
                let started = Instant::now();
                std::thread::spawn(move || {
                    // A wait that failed says nothing about how it ended.
                    let Ok(status) = child.wait() else { return };
                    let code = status.code();
                    let event = match code {
                        Some(127) => Event::NotStarted(number, title, command, "Its program is not installed here".into()),
                        Some(126) => Event::NotStarted(number, title, command, "Its program cannot be run".into()),
                        // Many launchers hand over to the app and exit at
                        // once, untroubled; one that fails at once (or is
                        // killed) may have been the app itself.
                        _ if code != Some(0) && started.elapsed() < CLOSED_AT_ONCE => Event::ClosedAtOnce(number, title, command, window),
                        _ => return,
                    };
                    let _ = events.unbounded_send(event);
                });
            }
            Err(error) => {
                eprintln!("molcajete: could not start `{}`: {error}", item.command);
                let _ = events.unbounded_send(Event::NotStarted(number, title, command, error.to_string()));
            }
        }
    }

    /// Whether `item`'s app was started a moment ago and its window has not
    /// appeared yet.
    pub(super) fn opening_now(&self, item: &Item) -> bool {
        item.window.as_ref().is_some_and(|find| {
            self.opening
                .iter()
                .any(|(opening, command, at)| opening == find && *command == item.command && at.elapsed() < OPENING_WAIT)
        })
    }

    /// Gives up on `item`'s app opening (it may never open), so A can start
    /// it again. Whether it was opening.
    pub(super) fn give_up_opening(&mut self, item: &Item) -> bool {
        let opening = self.opening_now(item);
        self.opening.retain(|(find, command, _)| Some(find) != item.window.as_ref() || *command != item.command);
        opening
    }

    /// Forgets the apps whose window has appeared, or that took too long.
    pub(super) fn settle_opening(&mut self) {
        let windows = &self.screen.windows;
        self.opening
            .retain(|(find, _, at)| at.elapsed() < OPENING_WAIT && !windows.iter().any(|window| find.finds(window)));
    }

    /// Whether the item's app or game has a window open.
    pub(super) fn running(&self, item: &Item) -> bool {
        item.window.as_ref().is_some_and(|find| self.screen.windows.iter().any(|window| find.finds(window)))
    }
}

/// The title of the app still opening (started a moment ago, its window not
/// up yet) that was started last, from the shelves' `items`.
pub(super) fn opening_title<'a>(
    opening: &[(windows::Match, String, Instant)],
    mut items: impl Iterator<Item = &'a Item>,
) -> Option<String> {
    let (find, command, _) = opening.iter().filter(|(_, _, at)| at.elapsed() < OPENING_WAIT).max_by_key(|(_, _, at)| *at)?;
    items.find(|item| item.window.as_ref() == Some(find) && item.command == *command).map(|item| item.title.clone())
}

/// Starts an app or game from its shell command, for as long as it likes. A
/// test copy only says what it would start. (Windows are acted on through
/// `windows`, not from here.)
pub(super) fn launch(command: &str) {
    if crate::dry_launch() {
        return eprintln!("molcajete: would run: {command}");
    }
    match std::process::Command::new("sh").arg("-c").arg(command).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => eprintln!("molcajete: could not start `{command}`: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(title: &str, command: &str, app_id: &str) -> Item {
        Item { title: title.into(), command: command.into(), window: Some(windows::Match::app(app_id)), ..library::search_tile("x") }
    }

    #[test]
    fn the_app_on_its_way_is_named() {
        let items = [
            app("YouTube", "exec yt", "molcajete-youtube"),
            app("Browser", "exec browser", "browser"),
            app("Steam", "steam", "steamwebhelper"),
            app("Discord", "exec molcajete --discord", crate::discord::APP_ID),
        ];
        let now = Instant::now();
        let opening = |list: &[(&str, &str, Duration)]| -> Vec<(windows::Match, String, Instant)> {
            list.iter().map(|(app_id, command, ago)| (windows::Match::app(app_id), command.to_string(), now - *ago)).collect()
        };
        assert_eq!(opening_title(&[], items.iter()), None);
        let one = opening(&[("molcajete-youtube", "exec yt", Duration::from_secs(1))]);
        assert_eq!(opening_title(&one, items.iter()).as_deref(), Some("YouTube"));
        // The one started last, of two.
        let two = opening(&[("browser", "exec browser", Duration::from_secs(1)), ("steamwebhelper", "steam", Duration::from_secs(3))]);
        assert_eq!(opening_title(&two, items.iter()).as_deref(), Some("Browser"));
        let discord = opening(&[("molcajete-discord", "exec molcajete --discord", Duration::from_secs(2))]);
        assert_eq!(opening_title(&discord, items.iter()).as_deref(), Some("Discord"));
        // Given up on by now: nothing on its way.
        let old = opening(&[("molcajete-youtube", "exec yt", OPENING_WAIT + Duration::from_secs(1))]);
        assert_eq!(opening_title(&old, items.iter()), None);
        // A cast's YouTube (another command) is not the tile's.
        let cast = opening(&[("molcajete-youtube", "exec yt 'https://www.youtube.com/tv?v=x'", Duration::from_secs(1))]);
        assert_eq!(opening_title(&cast, items.iter()), None);
    }
}
