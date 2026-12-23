//! Where a press on the home window goes, from a controller or the keyboard:
//! to a video, quick settings, Settings, the search page or a details page
//! when one is open, else to the shelves (moving along and between them, A
//! and Y on a tile, B, X and Start).

use super::*;

/// How many tiles LB and RB go along a shelf: about a screenful.
const JUMP: usize = 5;

impl Home {
    /// A press from a keyboard: a real one, or the on-screen keyboard, which
    /// types into whichever window has focus, this one while the home screen
    /// is in front (except on the search page, which it edits directly).
    /// What it types is text, not commands: only the search page takes it.
    /// Escape exists only on a real keyboard; it puts the on-screen one away.
    pub(super) fn key_nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        self.buttons_used(cx);
        self.repeating = false;
        self.from_keys = true;
        // Enter's binding runs on each key-down, repeats too, and stops the
        // key event there: no key-down listener sees it (gpui window.rs
        // `dispatch_key_event`). So whether Enter was already down is
        // told here, and its key-up (view.rs) clears it.
        self.enter_held = nav == Nav::Select && std::mem::replace(&mut self.enter_down, true);
        // The on-screen keyboard types with the pads: what wakes the screen
        // never got as far as this.
        if self.keyboard.is_none() && self.key_wakes(cx) {
            return;
        }
        // Enter (Start on the keyboard) finishes a Settings text box.
        if self.keyboard.is_some() && self.settings_typing() && nav == Nav::Select {
            return self.settings_nav(nav, cx);
        }
        if self.keyboard.is_some() && self.requests_typing() && nav == Nav::Select {
            return self.requests_nav(nav, cx);
        }
        if self.keyboard.is_some() && !self.search_in_front() {
            if nav == Nav::Back {
                self.close_keyboard(cx);
                cx.notify();
            }
            return;
        }
        self.nav(nav, cx);
    }

    pub(super) fn nav(&mut self, nav: Nav, cx: &mut Context<Self>) {
        crate::timing::note(|| format!("nav {nav:?}"));
        // Mashed B after stopping a video (see the controllers' loop).
        if self.back_guarded(nav) {
            return;
        }
        // The made-up playback for screenshots takes the keys, and so does a
        // video starting from here (the keyboard reaches this window while
        // the home screen is still in front).
        let demo = self.player.is_some_and(|handle| handle.read(cx).is_ok_and(|view| view.demo.is_some()));
        if demo || self.video_takes_presses(cx) {
            return self.player_nav(nav, cx);
        }
        // In the sleep timer's last minute, any press keeps the machine up.
        if self.snooze(cx) {
            return;
        }
        // A while a game's last run is asked about ends it and starts the
        // game; B puts the question away (apps.rs).
        if self.leftover_nav(nav) {
            return cx.notify();
        }
        // Quick settings is above everything and takes every press.
        if self.quick_in_front() {
            return self.quick_nav(nav, cx);
        }
        // A details page takes every press until B closes it, also when it
        // was opened from search (B then returns to the results), and goes
        // on taking them while it fades away.
        // Settings covers everything and takes every press while it is up.
        if self.settings_in_front() {
            return self.settings_nav(nav, cx);
        }
        // Y while "Now in English" is up opens that show, over the shelves,
        // search or a details page (english.rs).
        if nav == Nav::Details && self.open_english_ready() {
            return;
        }
        if self.requests_in_front() {
            return self.requests_nav(nav, cx);
        }
        if self.detail.as_ref().is_some_and(Detail::is_gone) {
            self.detail = None;
        }
        if self.detail.as_ref().is_some_and(|page| !page.is_open()) {
            return;
        }
        // X's menu, over the shelves or the search page (tile_menu.rs).
        if self.tile_menu.is_some() && self.detail.is_none() {
            return self.tile_menu_nav(nav, cx);
        }
        if self.search_in_front() {
            return self.search_nav(nav, cx);
        }
        self.last_input = Instant::now();
        if let Some(action) = self.detail.as_mut().filter(|page| page.is_open()).map(|page| page.nav(nav)) {
            match (action, self.jellyfin.clone()) {
                (detail::Action::Play(media), Some(session)) => {
                    sound::play(Sound::Select);
                    self.play_or_go_back(session, *media, cx);
                }
                (detail::Action::Again(media), Some(session)) => {
                    sound::play(Sound::Select);
                    self.play(session, *media, cx);
                }
                (detail::Action::Play(_) | detail::Action::Again(_), None) => self.play_signed_out(cx),
                (detail::Action::Say(what), _) => self.show_notice(what, "", LAVENDER),
                (detail::Action::Tell(what), _) => self.show_notice(what, "", LAVENDER),
                (detail::Action::English { series, title, on }, _) => self.english_turned(series, title, on),
                (detail::Action::Mark(mark), Some(session)) => self.mark_media(session, *mark),
                (detail::Action::Mark(_), None) => self.play_signed_out(cx),
                (detail::Action::Trash(ask), Some(session)) => self.trash_media(session, *ask),
                (detail::Action::Trash(_), None) => self.play_signed_out(cx),
                (detail::Action::Swap(swap), Some(session)) => self.swap_media(session, *swap),
                (detail::Action::Swap(_), None) => self.play_signed_out(cx),
                (detail::Action::Watch(what), _) => self.watch(what, cx),
                (detail::Action::None, _) => {}
            }
            cx.notify();
            return;
        }
        let before = (self.shelf, self.item[self.shelf]);
        let count = self.shelves[self.shelf].items.len();
        let item = &mut self.item[self.shelf];
        match nav {
            Nav::Left => *item = item.saturating_sub(1),
            Nav::Right => *item = (*item + 1).min(count - 1),
            Nav::Jump { on: false } => *item = item.saturating_sub(JUMP),
            Nav::Jump { on: true } => *item = (*item + JUMP).min(count - 1),
            // Up from the top row goes round to the bottom one and down from
            // the bottom back to the top, on a fresh press; a held direction
            // stops at the end.
            Nav::Up | Nav::Down => self.shelf = next_shelf(self.shelf, self.shelves.len(), nav == Nav::Up, !self.repeating),
            // A running item comes back to the front instead of starting again.
            Nav::Select => {
                let item = self.focused().clone();
                let shelf_name = self.shelves[self.shelf].name.clone();
                let whole_library = self.shelves[self.shelf].kind == library::Kind::Library;
                match (&item.media, &item.window, &self.jellyfin) {
                    // A video that was left for something else: back to it.
                    (Some(media), _, Some(session)) if self.waits(&item) => self.play_or_go_back(session.clone(), media.clone(), cx),
                    // Library shelves list series and movies to look into first.
                    (Some(media), _, Some(session)) if whole_library || detail::opens_on_select(media, &shelf_name) => {
                        self.open_detail(session.clone(), media.clone())
                    }
                    (Some(media), _, Some(session)) => self.play(session.clone(), media.clone(), cx),
                    (Some(_), _, None) => self.jellyfin_not_yet(),
                    // Not in the library: its page, to stream or ask for it.
                    _ if item.request.is_some() => {
                        if let Some(found) = item.request.clone() {
                            self.open_request_title(*found, cx);
                        }
                    }
                    _ if item.opens_search => match self.scope_of(self.shelf) {
                        Some(scope) => self.open_search(scope, true, cx),
                        None => self.search_not_yet(),
                    },
                    _ if item.command == desktop::COMMAND => self.enter_desktop(cx),
                    _ if item.opens_apps => self.open_search(search::Scope::Apps, false, cx),
                    _ if item.opens_add => self.open_search(search::Scope::Add, false, cx),
                    _ if item.opens_settings => self.open_settings(cx),
                    _ if item.opens_requests => self.open_requests(cx),
                    _ if item.connects_jellyfin => self.connect_jellyfin(),
                    _ => self.open_item(&item),
                }
            }
            Nav::Secondary => {
                let focused = self.focused().clone();
                if self.waits(&focused) {
                    sound::play(Sound::Back);
                    return self.close_aside(cx);
                }
                // On a show, movie or episode: a menu, to mark it watched.
                if let Some(media) = focused.media.clone() {
                    self.open_tile_menu(media);
                    return cx.notify();
                }
                // X on a tile still opening gives up on it (it may never
                // open), so A can try again.
                // Nor is a game waiting on its last run started after all.
                self.cancel_pending_steam();
                if self.give_up_opening(&focused) {
                    sound::play(Sound::Back);
                } else if !self.running(&focused) && self.open_app_menu(focused.clone()) {
                    // On an app that is not open: a menu, for its place here.
                    return cx.notify();
                }
                if !self.may_close(&focused) {
                    sound::play(Sound::Select);
                    return cx.notify();
                }
                self.stop_item(&focused);
            }
            // B puts away the Quick Connect code, or gives up on one still
            // being asked for. Else back to the start of the shelf, and from
            // there to the first one.
            Nav::Back => {
                let asking = std::mem::take(&mut self.connect_asking);
                if self.connect_code.take().is_some() || asking {
                    // Given up on: when it runs out it says nothing.
                    self.connect_attempt += 1;
                    sound::play(Sound::Back);
                } else if *item > 0 {
                    *item = 0;
                } else {
                    self.shelf = 0;
                }
            }
            // Y: the details page of any Jellyfin tile.
            Nav::Details => {
                match (self.focused().media.clone(), self.jellyfin.clone()) {
                    (Some(media), Some(session)) => {
                        sound::play(Sound::Select);
                        self.open_detail(session, media);
                    }
                    (Some(_), None) => self.jellyfin_not_yet(),
                    // Not in the library: its page, as A opens it.
                    _ => {
                        if let Some(found) = self.focused().request.clone() {
                            sound::play(Sound::Select);
                            self.open_request_title(*found, cx);
                        }
                    }
                }
            }
            // The menu button: the search of the shelf focus is on (Search
            // Games on the game shelves, Search Shows on Shows...). On the
            // Home row it is the All apps page.
            Nav::Search => match self.scope_of(self.shelf) {
                Some(search::Scope::Apps) => {
                    sound::play(Sound::Select);
                    self.open_search(search::Scope::Apps, false, cx);
                }
                Some(scope) => {
                    sound::play(Sound::Select);
                    self.open_search(scope, true, cx);
                }
                None => self.search_not_yet(),
            },
            Nav::Home | Nav::HomeButton | Nav::Keyboard | Nav::Mouse | Nav::MouseOff | Nav::PadGone | Nav::Wake | Nav::Quick | Nav::Volume { .. } => {}
        }
        let after = (self.shelf, self.item[self.shelf]);
        if after != before {
            sound::play(if after.0 != before.0 { Sound::Shelf } else { Sound::Move });
            self.focus_moved(before, cx);
        } else if matches!(nav, Nav::Left | Nav::Right | Nav::Up | Nav::Down | Nav::Jump { .. }) {
            sound::play(Sound::Bump);
        }
        match nav {
            Nav::Select => sound::play(Sound::Select),
            Nav::Secondary if self.running(self.focused()) => sound::play(Sound::Back),
            _ => {}
        }
        cx.notify();
    }

    /// The focus went from `before` to where it is now: glides there, and
    /// asks for what the tile it is on needs.
    pub(super) fn focus_moved(&mut self, before: (usize, usize), cx: &mut Context<Self>) {
        self.previous = Some(before);
        self.moved_at = Instant::now();
        self.closing_asked = None;
        self.want_hero();
        self.want_logos();
        self.read_ahead_later(cx);
    }
}
