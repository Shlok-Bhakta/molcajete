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
        // A game waiting on its last run (leftovers.rs) is not started now.
        self.cancel_pending_steam();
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
        let mut running: Vec<Item> = self.screen.windows.iter().filter_map(|window| library::running_game(window, name)).collect();
        // One tile for each game, however many windows it has open (Prism
        // Launcher and the Minecraft it started).
        let mut seen = std::collections::HashSet::new();
        running.retain(|game| seen.insert(game.window.clone().map(|find| find.app_id)));
        // A game added to Steam keeps its banner: Steam has no pictures of it.
        for game in &mut running {
            let tile = self.shelves.iter().flat_map(|shelf| &shelf.items).find(|item| item.window == game.window && item.brand.is_some());
            game.brand = tile.and_then(|tile| tile.brand.clone());
        }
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
        self.open(item, true);
    }

    /// `open_item`, looking first for what a Steam game's last run left
    /// behind (`look`), or not.
    fn open(&mut self, item: &Item, look: bool) {
        match &item.window {
            Some(find) if self.running(item) => {
                self.hand_over(Some(find));
                self.game_from_home = through_steam(item, find).then(|| (find.clone(), false));
                windows::bring_forward(find.front(&self.screen.windows))
            }
            // Already on its way: a second press would start it twice. So
            // is YouTube while a phone's cast is opening it.
            _ if self.opening_now(item) => {}
            _ if item.window.as_ref().is_some_and(|find| find.app_id == youtube::APP_ID) && self.cast_watch.waiting() => {}
            _ if look && let Some(id) = leftovers_of(item, crate::test_copy()) => self.look_for_leftovers(item, id),
            _ if !item.command.is_empty() => {
                // Only an app with a window to wait for (not, say, Steam's
                // downloads page) is shown as opening.
                if let Some(find) = &item.window {
                    self.opening.retain(|(_, _, at)| at.elapsed() < OPENING_WAIT);
                    self.opening.push((find.clone(), item.command.clone(), Instant::now()));
                }
                self.hand_over(item.window.as_ref());
                self.game_from_home = item.window.clone().filter(|find| through_steam(item, find)).map(|find| (find, false));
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

/// What a press on a game's tile said while its last run's processes were
/// up (`on_leftovers`): A ends them and starts it, B does nothing.
const LEFTOVER_CHOICE: &str = "A ends it and starts again  ·  B cancels";

/// A Steam game's start waiting on its last run (leftovers.rs): a look for
/// it, the question about it, or its end. Numbered, so anything started,
/// brought forward or given up on since leaves the game unstarted.
#[derive(Default)]
pub(super) struct SteamPending {
    number: u64,
    /// The game asked about, and its last run's processes (held until the
    /// question goes).
    asked: Option<(Item, crate::leftovers::Found)>,
}

impl SteamPending {
    /// Nothing pending goes ahead: a new number, for a new look or end if
    /// any. Whether a question was up.
    fn cancel(&mut self) -> bool {
        self.number += 1;
        self.asked.take().is_some()
    }

    fn latest(&self, number: u64) -> bool {
        number == self.number
    }
}

impl Home {
    /// Looks on a thread of its own for what game `id`'s last run left
    /// behind, before `item` starts it (`on_leftovers`).
    fn look_for_leftovers(&mut self, item: &Item, id: String) {
        let number = self.cancel_pending_steam();
        let (events, boxed) = (self.events.clone(), Box::new(item.clone()));
        let looked = std::thread::Builder::new().name("leftovers".into()).spawn(move || {
            // Not when its tile opens its page for an update instead.
            let found = if library::ready_to_play(&id) { crate::leftovers::find(&id) } else { Default::default() };
            let _ = events.unbounded_send(Event::Leftovers(number, boxed, found));
        });
        if looked.is_err() {
            self.open(item, false);
        }
    }

    /// What look number `number` found for `item`: nothing, and it starts
    /// as always (or comes forward, should its window have come meanwhile);
    /// else the question. A later press made since wins.
    pub(super) fn on_leftovers(&mut self, number: u64, item: Item, found: crate::leftovers::Found) {
        if !self.steam.latest(number) {
            return;
        }
        if !asks(!found.is_empty(), self.running(&item)) {
            return self.open(&item, false);
        }
        self.notify(format!("{} is still running in the background, maybe still starting", item.title), LEFTOVER_CHOICE, YELLOW);
        self.steam.asked = Some((item, found));
    }

    /// Nothing waiting on a game's last run goes ahead: its look or end is
    /// forgotten, and its question put away with what it held. The new
    /// number, for a look or end started now.
    pub(super) fn cancel_pending_steam(&mut self) -> u64 {
        if self.steam.cancel() {
            self.hide_leftover_question();
        }
        self.steam.number
    }

    fn hide_leftover_question(&mut self) {
        if let Some(notice) = self.notice.as_mut().filter(|notice| notice.detail == LEFTOVER_CHOICE) {
            notice.shown.hide_at(Instant::now());
        }
    }

    /// The question goes with its notice: when that is gone, replaced or
    /// out of time, what it held is let go of (on every tick).
    pub(super) fn expire_leftover_question(&mut self) {
        let up = self.notice.as_ref().is_some_and(|notice| notice.detail == LEFTOVER_CHOICE && notice.since.elapsed() < NOTICE_TIME);
        if !up {
            self.put_away_leftover_question();
        }
    }

    /// The question, if up, goes, with its notice and what it held. (While
    /// it is up nothing else is pending.)
    pub(super) fn put_away_leftover_question(&mut self) {
        if self.steam.asked.is_some() {
            self.cancel_pending_steam();
        }
    }

    /// A press while the question is up: A ends the last run and then starts
    /// the game, B only puts the question away; anything else puts it away
    /// and goes on as usual. A held key's repeats do nothing. Whether the
    /// press is used up.
    pub(super) fn leftover_nav(&mut self, nav: Nav) -> bool {
        self.expire_leftover_question();
        if self.steam.asked.is_none() {
            return false;
        }
        // Under a page that takes the press, it goes away too.
        if self.quick_in_front() || self.settings_in_front() || self.requests_in_front() {
            self.put_away_leftover_question();
            return false;
        }
        let fresh = fresh_select(self.from_keys, self.repeating, self.enter_held);
        if nav == Nav::Select && !fresh {
            return true;
        }
        let Some((item, found)) = self.steam.asked.take() else { return false };
        self.hide_leftover_question();
        let number = self.cancel_pending_steam();
        match nav {
            // Its window came meanwhile: as A on a running game.
            Nav::Select if self.running(&item) => self.open(&item, false),
            Nav::Select => {
                sound::play(Sound::Select);
                // Shown as opening, and A on it ignored, while it is ended.
                let at = Instant::now();
                if let Some(find) = &item.window {
                    self.opening.retain(|(_, _, at)| at.elapsed() < OPENING_WAIT);
                    self.opening.push((find.clone(), item.command.clone(), at));
                }
                let (events, boxed) = (self.events.clone(), Box::new(item.clone()));
                let ending = std::thread::Builder::new().name("leftovers-end".into()).spawn(move || {
                    crate::leftovers::end(found);
                    let _ = events.unbounded_send(Event::LeftoversEnded(number, boxed, at));
                });
                if ending.is_err() {
                    forget_mark(&mut self.opening, &item, at);
                }
            }
            Nav::Back => sound::play(Sound::Back),
            _ => return false,
        }
        true
    }

    /// The last run asked about is ended: the game starts, unless anything
    /// was started, brought forward or given up on (X) since. Only its own
    /// "Opening" mark (made at `at`) goes: a newer press's stays.
    pub(super) fn on_leftovers_ended(&mut self, number: u64, item: Item, at: Instant) {
        forget_mark(&mut self.opening, &item, at);
        if self.steam.latest(number) {
            self.open(&item, false);
        }
    }
}

/// Takes away `item`'s "Opening" mark made at `at`, and no other.
fn forget_mark(opening: &mut Vec<(windows::Match, String, Instant)>, item: &Item, at: Instant) {
    opening.retain(|(find, command, when)| !(Some(find) == item.window.as_ref() && *command == item.command && *when == at));
}

/// Whether A is a fresh press, not a held key repeating: from a
/// controller, A never repeats (only directions do, `repeating`); from a
/// keyboard, Enter must not have been down already (`enter_held`), as it
/// is when held, whatever started the look.
fn fresh_select(from_keys: bool, repeating: bool, enter_held: bool) -> bool {
    if from_keys { !enter_held } else { !repeating }
}

/// Whether `item`, found on screen by `find`, is a game started through
/// Steam: a Steam game, or one added to Steam from outside its store, whose
/// window has a name of its own.
pub(super) fn through_steam(item: &Item, find: &windows::Match) -> bool {
    item.game.is_some() || find.app_id.starts_with("steam_app_")
}

/// The Steam game (its id) whose last run to look for before `item`
/// starts: only a game's own tile, never a desktop app that names its
/// window after one, Steam's downloads, or anything in a test copy (which
/// may be on a display of its own, and must not end the TV's game).
fn leftovers_of(item: &Item, test_copy: bool) -> Option<String> {
    let id = &item.game.as_ref()?.id;
    let tile = item.window.as_ref().is_some_and(|find| find.app_id == format!("steam_app_{id}"));
    (tile && !test_copy && !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())).then(|| id.clone())
}

/// Whether to ask before starting a game: only when its last run left
/// something and it has no window now (then it comes forward instead).
fn asks(leftovers: bool, running: bool) -> bool {
    leftovers && !running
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
    fn only_a_games_own_tile_looks_for_its_last_run() {
        use crate::steam;
        let game = steam::Game {
            id: "2868840".into(),
            name: "Slay the Spire 2".into(),
            installed: true,
            last_played: 0,
            minutes: 0,
            download: steam::Download::None,
        };
        let tile = Item { game: Some(game.clone()), ..app("Slay the Spire 2", "steam x", "steam_app_2868840") };
        assert_eq!(leftovers_of(&tile, false).as_deref(), Some("2868840"));
        // Never in a test copy.
        assert_eq!(leftovers_of(&tile, true), None);
        // A desktop app naming its window after a game, and Steam's
        // downloads (no window to wait for) are not the game's tile.
        assert_eq!(leftovers_of(&app("Mod tool", "tool", "steam_app_2868840"), false), None);
        assert_eq!(leftovers_of(&Item { window: None, ..tile.clone() }, false), None);
        assert_eq!(leftovers_of(&app("YouTube", "exec yt", "molcajete-youtube"), false), None);
        let other = Item { game: Some(steam::Game { id: "1;reboot".into(), ..game }), ..app("x", "x", "steam_app_1;reboot") };
        assert_eq!(leftovers_of(&other, false), None);
        // Nothing left: it starts as always. Its window up: it comes forward.
        assert!(!asks(false, false));
        assert!(!asks(false, true));
        assert!(!asks(true, true));
        assert!(asks(true, false));
    }

    #[test]
    fn only_a_fresh_a_ends_a_last_run() {
        // Enter as the binding sees it: down on each key-down (repeats
        // too), up on its key-up (nav.rs `key_nav`, view.rs).
        let mut down = false;
        let mut select = || std::mem::replace(&mut down, true);
        // Enter pressed (it may be what looked), then held: its repeats do
        // nothing, whatever started the look.
        assert!(fresh_select(true, false, select()));
        assert!(!fresh_select(true, false, select()));
        assert!(!fresh_select(true, false, select()));
        // A controller's A looked while nothing was held: the first fresh
        // Enter answers.
        let mut down = false;
        assert!(fresh_select(true, false, std::mem::replace(&mut down, true)));
        // A controller's A never repeats; a repeat is a held direction.
        assert!(fresh_select(false, false, false));
        assert!(!fresh_select(false, true, false));
    }

    #[test]
    fn anything_else_cancels_a_pending_game() {
        let tile = app("Slay the Spire 2", "steam x", "steam_app_2868840");
        let mut steam = SteamPending::default();
        // A looks (`look_for_leftovers`); quick settings open, or X, a
        // video, a cast or another start, before it is back: what it then
        // finds is ignored (`on_leftovers`), question or no question.
        steam.cancel();
        let look = steam.number;
        assert!(!steam.cancel(), "no question up yet");
        assert!(!steam.latest(look));
        // A question up: it goes with what it held, and the A that would
        // have answered it finds nothing to end.
        steam.cancel();
        let look = steam.number;
        assert!(steam.latest(look));
        steam.asked = Some((tile.clone(), crate::leftovers::Found::default()));
        assert!(steam.cancel(), "the question goes, with what it held");
        assert!(steam.asked.is_none() && !steam.latest(look));
        // A stale end takes away only its own "Opening" mark.
        let (old, new) = (Instant::now(), Instant::now() + Duration::from_millis(1));
        let find = windows::Match::app("steam_app_2868840");
        let mut opening = vec![(find.clone(), "steam x".to_string(), old), (find.clone(), "steam x".to_string(), new)];
        forget_mark(&mut opening, &tile, old);
        assert_eq!(opening, [(find, "steam x".to_string(), new)]);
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
