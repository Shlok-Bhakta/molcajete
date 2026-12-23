//! Opening apps and games from the home screen and following them: the
//! controllers handed over, the tile marked as opening until its window
//! comes, running games kept on the Home row, and the TV taken back when
//! nothing is left in front.

use super::*;
use crate::prism;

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
    /// else's otherwise. Quick settings over anything has them too.
    pub(super) fn sync_pads(&self) {
        let front = self.front();
        let ours = front.home || front.player || front.youtube;
        let handing = self.handed_over.is_some_and(|at| at.elapsed() < HAND_OVER);
        // Quick settings over a game has the pads to itself.
        let panel = self.quick_over() && self.quick_in_front();
        // The press that wakes a dimmed screen is not the game's either.
        self.own_pads.store(panel || self.rest.resting() || (ours && !handing), Ordering::Relaxed);
    }

    /// Puts the home screen back in front if something else (Steam, mostly)
    /// has pulled itself forward since the home screen was asked for (see
    /// `STAY_HOME`). Its own video player is left alone.
    pub(super) fn keep_home(&mut self) {
        // Nor over the desktop, as a game quits there.
        if self.on_desktop() {
            return;
        }
        let now = Instant::now();
        self.stay_home = self.stay_home.filter(|&until| now < until);
        self.leave_steam = self.leave_steam.filter(|&until| now < until);
        let big_picture = self.screen.steam_ui_in_front();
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
    ///
    /// A launcher's window going (Prism Launcher's "Please wait...") is not
    /// the end of it: the game it starts may show nothing for a while yet.
    /// The tile says it is opening until then (`keep_loading`).
    pub(super) fn watch_game_from_home(&mut self, cx: &mut Context<Self>) {
        let Some(game) = &mut self.game_from_home else { return };
        match game.look(&self.screen.windows) {
            Went::Nowhere => {}
            Went::Quit => {
                self.game_from_home = None;
                self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
            }
            Went::Loading => {
                let find = game.find.clone();
                self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
                let shelved = self.shelves.iter().flat_map(|shelf| &shelf.items);
                let tile = shelved.filter(|item| !item.is_running_game && !item.command.is_empty()).find(|item| item.window.as_ref() == Some(&find));
                if let Some(tile) = tile {
                    let id = find.app_id.strip_prefix("steam_app_").unwrap_or(&find.app_id);
                    self.keep_loading(find.clone(), tile.command.clone(), id.to_string(), cx);
                }
            }
        }
    }

    /// Marks a game's tile as opening for as long as its processes are up
    /// and its window has not come, a few minutes at most: its launcher's
    /// window has gone, and a Minecraft with many mods takes its time.
    fn keep_loading(&mut self, find: windows::Match, command: String, id: String, cx: &mut Context<Self>) {
        let started = Instant::now();
        let launch = self.launches;
        self.opening.push((find.clone(), command.clone(), started));
        cx.spawn(async move |this, cx| {
            // Prism Launcher has no window and no game yet for a while.
            let mut preparing = prism::is(&id);
            loop {
                cx.background_executor().timer(LOADING_LOOK).await;
                let id = id.clone();
                preparing &= started.elapsed() < PREPARING_WAIT;
                let look = move || if prism::is(&id) { (prism::up(&id), preparing && prism::running()) } else { (!crate::leftovers::find(&id).is_empty(), false) };
                let (loading, still) = cx.background_executor().spawn(async move { look() }).await;
                preparing &= !loading;
                let up = loading || still;
                let look = this.update(cx, |home, cx| {
                    let mark = home.opening.iter_mut().find(|(opening, started, _)| *opening == find && *started == command);
                    // Its window came, X gave up on it, or something else
                    // was started since.
                    let Some(mark) = mark.filter(|_| launch == home.launches) else { return false };
                    if up && started.elapsed() < LOADING_WAIT {
                        mark.2 = Instant::now();
                        return true;
                    }
                    // Its launcher was only closed.
                    home.opening.retain(|(opening, started, _)| !(*opening == find && *started == command));
                    cx.notify();
                    false
                });
                if !look.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Running Steam games get tiles at the front of the first shelf, so they
    /// can be returned to or closed even though games live in Big Picture.
    pub(super) fn place_running_games(&mut self, unseen: bool) {
        let name = |id: &str| {
            let mut games = self.shelves.iter().flat_map(|shelf| &shelf.items).filter_map(|item| item.game.as_ref());
            games.find(|game| game.id == id).map(|game| game.name.clone())
        };
        let mut running: Vec<Item> = self.screen.windows.iter().filter_map(|window| library::running_game(window, name)).collect();
        // Downloads make way for a game (requests/giving_way.rs).
        crate::requests::giving_way::games_running(self.screen.windows.iter().any(windows::is_game));
        // One tile for each game, however many windows it has open (Prism
        // Launcher and the Minecraft it started).
        let mut seen = std::collections::HashSet::new();
        running.retain(|game| seen.insert(game.window.clone().map(|find| find.app_id)));
        // A game added to Steam looks as it does on its shelf: Steam itself
        // has no pictures of it.
        for game in &mut running {
            let mut tiles = self.shelves.iter().flat_map(|shelf| &shelf.items);
            if let Some(tile) = tiles.find(|item| item.window == game.window && item.game.is_some()) {
                (game.tile, game.hero, game.brand) = (tile.tile.clone(), tile.hero.clone(), tile.brand.clone());
            }
        }
        running.extend(self.open_without_a_tile());
        // A video that was left for something else, first of all.
        running.splice(0..0, self.aside_tile());
        let shelf = &mut self.shelves[0];
        let focused_title = shelf.items.get(self.item[0]).map(|item| item.title.clone());
        let before = shelf.items.iter().take_while(|item| item.is_running_game).count();
        shelf.items.retain(|item| !item.is_running_game);
        let after = running.len();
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

    /// Back from an app or a game that is still open (`left`): the focus goes
    /// to its tile, so A returns to it. Not when the focused tile is it
    /// already (a game's own, on a shelf of games), nor under a page.
    pub(super) fn focus_left(&mut self, left: &windows::Window) {
        let its = |item: &Item| item.window.as_ref().is_some_and(|find| find.finds(left));
        let page = self.settings_in_front() || self.requests_in_front() || self.search_in_front() || self.detail.is_some();
        // By its name: its title may have changed since.
        let open = self.screen.windows.iter().any(|window| window.app_id == left.app_id);
        if page || !open || its(self.focused()) {
            return;
        }
        if let Some(at) = self.shelves[0].items.iter().position(its) {
            self.shelf = 0;
            self.item[0] = at;
            self.ribbon.settle(0, at, self.shelves[0].items.len());
        }
    }

    /// Tiles for the windows no tile on the Home row stands for: an app
    /// opened from All apps, one taken off the row, or the Minecraft a launcher outside Steam
    /// started. Without one there was no way back to it, or to close it.
    fn open_without_a_tile(&mut self) -> Vec<Item> {
        self.open_tiles.retain(|(app_id, _)| self.screen.windows.iter().any(|window| window.app_id == *app_id));
        let row = &self.shelves[0].items;
        let mut tiles: Vec<Item> = Vec::new();
        for window in self.screen.windows.iter().filter(|window| windows::someones_app(window) || library::taken_off(window)) {
            let shown = row.iter().filter(|item| !item.is_running_game).chain(&tiles);
            if shown.filter_map(|item| item.window.as_ref()).any(|find| find.finds(window)) {
                continue;
            }
            // Made once for as long as it is open: its app is looked up in
            // files, and a title that keeps changing would lose the focus.
            let tile = match self.open_tiles.iter().find(|(app_id, _)| *app_id == window.app_id) {
                Some((_, tile)) => tile.clone(),
                None => {
                    let tile = library::open_window(window);
                    self.open_tiles.push((window.app_id.clone(), tile.clone()));
                    tile
                }
            };
            tiles.push(tile);
        }
        tiles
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
                self.game_from_home = followed(item, find).then(|| FromHome::new(find.clone()));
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
                    self.sync_sharp();
                }
                self.hand_over(item.window.as_ref());
                self.game_from_home = item.window.clone().filter(|find| followed(item, find)).map(FromHome::new);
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
        if opening {
            self.search_waits = None;
        }
        self.opening.retain(|(find, command, _)| Some(find) != item.window.as_ref() || *command != item.command);
        opening
    }

    /// Forgets the apps whose window has appeared, or that took too long.
    pub(super) fn settle_opening(&mut self) {
        let (windows, waiting) = (&self.screen.windows, self.opening.len());
        self.opening
            .retain(|(find, _, at)| at.elapsed() < OPENING_WAIT && !windows.iter().any(|window| find.finds(window)));
        // Not said any more by the time the home screen is seen again.
        if self.opening.len() < waiting && self.notice.as_ref().is_some_and(|notice| notice.detail == ON_ITS_WAY) {
            self.notice = None;
        }
    }

    /// Closes the item's app or game, if it is open.
    pub(super) fn stop_item(&mut self, item: &Item) {
        if let Some(find) = item.window.as_ref().filter(|_| self.running(item)) {
            let steams = through_steam(item, find);
            // Steam's by its number; any other by the name it goes by here.
            windows::stop(if steams { find.clone() } else { find.front(&self.screen.windows) });
            if steams {
                self.leave_steam = Some(Instant::now() + LEAVE_STEAM);
            }
        }
    }

    /// X on the tile of something open: whether it is to be closed now. A
    /// game may not have saved, so there X is pressed twice.
    pub(super) fn may_close(&mut self, item: &Item) -> bool {
        if !self.running(item) || !loses(item) || self.asked_to_close(item) {
            self.closing_asked = None;
            return true;
        }
        self.closing_asked = Some((item.title.clone(), Instant::now()));
        false
    }

    /// Whether X was just pressed on its tile, and closes it now.
    pub(super) fn asked_to_close(&self, item: &Item) -> bool {
        self.closing_asked.as_ref().is_some_and(|(title, at)| *title == item.title && at.elapsed() < quick::CONFIRM_TIME)
    }

    /// Whether the item's app or game has a window open.
    pub(super) fn running(&self, item: &Item) -> bool {
        self.waits(item) || item.window.as_ref().is_some_and(|find| self.screen.windows.iter().any(|window| find.finds(window)))
    }
}

/// Whether closing it can lose something: a game, or whatever was opened from
/// All apps. The home screen's own apps (YouTube, the browser) hold nothing.
fn loses(item: &Item) -> bool {
    item.game.is_some() || item.is_running_game && !item.window.as_ref().is_some_and(|find| library::own(&find.app_id))
}

/// A game started or brought forward from here through Steam, followed until
/// it quits (`watch_game_from_home`).
#[derive(Debug)]
pub(super) struct FromHome {
    find: windows::Match,
    /// It has had a window.
    seen: bool,
    /// Its launcher's was the only one it had at the last look.
    launcher: bool,
}

/// What became of a game's windows since the last look.
#[derive(Debug, PartialEq)]
enum Went {
    /// It has one, or has had none yet.
    Nowhere,
    /// Its launcher's went, and nothing came after it yet.
    Loading,
    /// Its own went.
    Quit,
}

impl FromHome {
    fn new(find: windows::Match) -> Self {
        FromHome { find, seen: false, launcher: false }
    }

    fn look(&mut self, open: &[windows::Window]) -> Went {
        // Steam's number is on its launcher too, and Prism Launcher's own
        // name for it only on the game.
        let launcher = |window: &windows::Window| prism::is(&self.find.app_id) && windows::is_prism(window);
        let mut its = open.iter().filter(|window| self.find.finds(window) || launcher(window)).peekable();
        if its.peek().is_some() {
            self.seen = true;
            self.launcher = its.all(windows::made_for_mouse);
            return Went::Nowhere;
        }
        match (std::mem::take(&mut self.seen), std::mem::take(&mut self.launcher)) {
            (false, _) => Went::Nowhere,
            (true, true) => Went::Loading,
            (true, false) => Went::Quit,
        }
    }
}

/// How often a game its launcher is loading is looked for.
const LOADING_LOOK: Duration = Duration::from_secs(2);
/// The longest a game can take to show its window after its launcher's went
/// and still be shown as opening.
const LOADING_WAIT: Duration = Duration::from_secs(300);
/// How long Prism Launcher may take to start the game once its window has
/// gone: it is looking through the mods.
const PREPARING_WAIT: Duration = Duration::from_secs(45);

/// Said under "Opening …" until its window is there (`settle_opening`).
pub(super) const ON_ITS_WAY: &str = "One moment";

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
    !prism::is(&find.app_id) && (item.game.is_some() || find.app_id.starts_with("steam_app_"))
}

/// Whether what becomes of it is followed (`FromHome`): a game's launcher
/// goes before the game is there.
fn followed(item: &Item, find: &windows::Match) -> bool {
    prism::is(&find.app_id) || through_steam(item, find)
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
    fn a_launcher_closing_is_its_game_loading() {
        let window = |app_id: &str| windows::Window { app_id: app_id.into(), title: String::new(), game: Some("steam_app_7".into()) };
        let (prism, minecraft) = (window("org.prismlauncher.PrismLauncher"), window("Minecraft* 1.21.1"));
        let mut game = FromHome::new(windows::Match::app("steam_app_7"));
        assert_eq!(game.look(&[]), Went::Nowhere);
        assert_eq!(game.look(std::slice::from_ref(&prism)), Went::Nowhere);
        // "Please wait..." goes, and Minecraft is a while yet: said once.
        assert_eq!(game.look(&[]), Went::Loading);
        assert_eq!(game.look(&[]), Went::Nowhere);
        assert_eq!(game.look(std::slice::from_ref(&minecraft)), Went::Nowhere);
        assert_eq!(game.look(&[]), Went::Quit);
        // Quit with its launcher still open: the launcher closing after it
        // may be another game loading, which only its processes tell.
        assert_eq!(game.look(&[prism.clone(), minecraft]), Went::Nowhere);
        assert_eq!(game.look(&[prism]), Went::Nowhere);
        assert_eq!(game.look(&[]), Went::Loading);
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
