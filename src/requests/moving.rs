//! Presses on the Requests page: moving between tabs, results, requests
//! and servers, and the text box. The shelves' are in browse.rs, a title
//! page's in title.rs.

use super::*;

impl Requests {
    pub fn nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        if self.closing.is_some() {
            return Outcome::Close;
        }
        if self.popup.is_some() {
            return self.popup_nav(nav, keyboard);
        }
        // A title's page is over the tabs: presses are its own.
        if self.title().is_some() {
            let outcome = self.title_nav(nav);
            // Opened for one title: its last page going takes the whole
            // page with it, back to where it was opened from.
            if self.alone && self.title().is_none() && self.closing.is_none() {
                self.closing = Some(Instant::now());
                self.stop();
                return Outcome::Close;
            }
            return outcome;
        }
        let before = (self.tab, self.in_tab, self.request_row, self.download_row, self.trash_row, self.server_row);
        // LB and RB: the tab before or after, from inside one too.
        let nav = match nav {
            Nav::Jump { on } => {
                self.in_tab = false;
                if on { Nav::Down } else { Nav::Up }
            }
            // A list with nothing in it: the press is for the tabs.
            Nav::Up | Nav::Down if self.nothing_listed() => {
                self.in_tab = false;
                nav
            }
            nav => nav,
        };
        let outcome = if !self.in_tab {
            match nav {
                Nav::Up | Nav::Down => {
                    let to = if nav == Nav::Up { self.tab.saturating_sub(1) } else { (self.tab + 1).min(TABS.len() - 1) };
                    if to != self.tab {
                        self.tab = to;
                        self.tab_at = Instant::now();
                        if self.tab() == Tab::Trash {
                            self.read_trash();
                        }
                    } else {
                        sound::play(Sound::Bump);
                    }
                    Outcome::Stay
                }
                Nav::Right | Nav::Select if self.nothing_listed() => {
                    sound::play(Sound::Bump);
                    Outcome::Stay
                }
                Nav::Right | Nav::Select => {
                    self.in_tab = true;
                    Outcome::Stay
                }
                Nav::Back => return self.close(),
                _ => Outcome::Stay,
            }
        } else {
            match self.tab() {
                Tab::Requests => self.requests_nav(nav),
                Tab::Downloads => {
                    let count = self.downloads.as_ref().map_or(0, Vec::len);
                    match nav {
                        Nav::Up if self.download_row > 0 => self.download_row -= 1,
                        Nav::Down if self.download_row + 1 < count => self.download_row += 1,
                        Nav::Select if self.download_row < count => self.open_download_choice(),
                        Nav::Back | Nav::Left => self.in_tab = false,
                        _ => {}
                    }
                    Outcome::Stay
                }
                Tab::Trash => self.trash_nav(nav),
                Tab::Servers => self.servers_nav(nav),
            }
        };
        let after = (self.tab, self.in_tab, self.request_row, self.download_row, self.trash_row, self.server_row);
        if after != before {
            self.moved_at = Instant::now();
            sound::play(if after.0 != before.0 || after.1 != before.1 { Sound::Shelf } else { Sound::Move });
        } else if bumped(nav, self.in_tab, self.tab()) {
            // An end of a list: it says so, as everywhere else.
            sound::play(Sound::Bump);
        }
        outcome
    }

    /// Whether a question is up over the page, that a click beside it puts
    /// away: not a text box, and what was typed in it.
    pub fn asks(&self) -> bool {
        self.popup.as_ref().is_some_and(|popup| !matches!(popup, Popup::Text { .. }))
    }

    /// Puts the focus on what the mouse clicked: whether A is to be pressed
    /// on it then.
    pub fn point(&mut self, spot: Spot) -> bool {
        if self.closing.is_some() {
            return false;
        }
        if let Some(popup) = self.popup.as_mut() {
            return match (popup, spot) {
                (Popup::Trash { choice, .. } | Popup::Download { choice, .. } | Popup::Quality { choice, .. }, Spot::Choice(to)) => {
                    *choice = to;
                    true
                }
                _ => false,
            };
        }
        if self.title().is_some() {
            return self.title_point(spot);
        }
        match spot {
            Spot::Section(to) if to < TABS.len() => {
                self.in_tab = false;
                if to != self.tab {
                    sound::play(Sound::Shelf);
                    (self.tab, self.tab_at, self.moved_at) = (to, Instant::now(), Instant::now());
                    if self.tab() == Tab::Trash {
                        self.read_trash();
                    }
                }
                false
            }
            Spot::Row(to) => {
                (self.in_tab, self.moved_at) = (true, Instant::now());
                match self.tab() {
                    Tab::Requests => self.request_row = to,
                    Tab::Downloads => self.download_row = to,
                    Tab::Trash => self.trash_row = to,
                    Tab::Servers => self.server_row = to,
                }
                // The filter has its arrows.
                !(self.tab() == Tab::Requests && to == 0)
            }
            _ => false,
        }
    }

    /// The wheel over the tabs, or the list beside them.
    pub fn point_side(&mut self, rows: bool) {
        if self.popup.is_none() && self.title().is_none() && !(rows && self.nothing_listed()) {
            self.in_tab = rows;
        }
    }

    /// The wheel over a row of a title's page.
    pub fn point_row(&mut self, spot: Spot) {
        if self.popup.is_none() {
            self.title_point_row(spot);
        }
    }

    /// Whether this tab is a list with nothing in it, so no row can be
    /// focused.
    pub(super) fn nothing_listed(&self) -> bool {
        match self.tab() {
            Tab::Downloads => self.downloads.as_ref().is_none_or(Vec::is_empty),
            Tab::Trash => self.trash_rows() == 0,
            Tab::Requests | Tab::Servers => false,
        }
    }

    /// Back to the tabs when the list the focus was in turned out empty, or
    /// its last thing went: something on the page is always focused.
    pub(super) fn leave_empty(&mut self) {
        if self.in_tab && self.nothing_listed() {
            self.in_tab = false;
            self.moved_at = Instant::now();
        }
    }

    pub(super) fn requests_nav(&mut self, nav: Nav) -> Outcome {
        let count = self.tracked.as_ref().and_then(|tracked| tracked.as_ref().ok()).map_or(0, Vec::len);
        // Row 0 is the filter, then one row per request.
        match nav {
            Nav::Up if self.request_row > 0 => self.request_row -= 1,
            Nav::Down if self.request_row < count => self.request_row += 1,
            Nav::Left | Nav::Right | Nav::Select if self.request_row == 0 => {
                let (at, many) = (self.filter.load(Ordering::Relaxed), api::FILTERS.len());
                // A goes on to the next, as in Settings.
                let filter = if nav == Nav::Select { (at + 1) % many } else { step(at, many, nav, self.repeating) };
                self.filter.store(filter, Ordering::Relaxed);
                self.tracked = None;
                self.poll_now.store(true, Ordering::Relaxed);
                sound::play(Sound::Move);
            }
            Nav::Select => {
                if let Some(request) = self.tracked.as_ref().and_then(|tracked| tracked.as_ref().ok()).and_then(|tracked| tracked.get(self.request_row - 1)).cloned() {
                    // With what is known of it, so the page shows at once.
                    let key = (request.kind, request.tmdb_id);
                    let brief = self.known_of(key).unwrap_or_else(|| title::unknown(request.kind, request.tmdb_id));
                    self.open_title(Found { state: request.state, ..brief });
                }
            }
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn servers_nav(&mut self, nav: Nav) -> Outcome {
        let rows = server_rows();
        match nav {
            Nav::Up if self.server_row > 0 => self.server_row -= 1,
            Nav::Down if self.server_row + 1 < rows.len() => self.server_row += 1,
            Nav::Select => match rows[self.server_row] {
                ServerRow::Url(service) => {
                    let text = self.servers.lock().map(|servers| servers.resolve(service).url).unwrap_or_default();
                    self.open_popup(Popup::Text { purpose: TextFor::Url(service), text });
                    return Outcome::OpenKeyboard;
                }
                // A key is never shown again, only replaced.
                ServerRow::Key(service) => {
                    self.open_popup(Popup::Text { purpose: TextFor::Key(service), text: String::new() });
                    return Outcome::OpenKeyboard;
                }
                ServerRow::Check => self.check(),
            },
            Nav::Back | Nav::Left => self.in_tab = false,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn popup_nav(&mut self, nav: Nav, keyboard: bool) -> Outcome {
        let Some(popup) = self.popup.as_ref() else { return Outcome::Stay };
        match popup {
            Popup::Text { .. } => match nav {
                Nav::Select => self.submit_text(),
                Nav::Back if keyboard => Outcome::CloseKeyboard,
                Nav::Back => {
                    sound::play(Sound::Back);
                    self.popup = None;
                    Outcome::CloseKeyboard
                }
                _ => Outcome::Stay,
            },
            Popup::Trash { .. } => self.trash_popup_nav(nav),
            Popup::Download { .. } => self.download_popup_nav(nav),
            Popup::Quality { .. } => self.quality_popup_nav(nav),
        }
    }

    pub(super) fn submit_text(&mut self) -> Outcome {
        let Some(Popup::Text { purpose, text }) = self.popup.take() else { return Outcome::Stay };
        let text = text.trim().to_string();
        match purpose {
            TextFor::Url(service) | TextFor::Key(service) => {
                let saved = self.servers.lock().map(|mut servers| {
                    let server = servers.saved_mut(service);
                    match purpose {
                        TextFor::Url(_) => server.url = text,
                        _ => server.key = text,
                    }
                    servers.clone()
                });
                let saved = match saved.map_err(|_| ()) {
                    // A test copy keeps its changes to itself, unless told where to save.
                    Ok(_) if crate::dry_launch() && std::env::var_os("MOLCAJETE_MEDIA_SERVERS").is_none() => Ok(()),
                    Ok(servers) => servers::save(&servers),
                    Err(_) => Err("could not save".into()),
                };
                match saved {
                    Ok(()) => {
                        sound::play(Sound::Select);
                        self.say(format!("Saved {}", service.name()), false);
                        self.checks.remove(&service);
                        self.poll_now.store(true, Ordering::Relaxed);
                    }
                    Err(error) => self.say(format!("Could not save: {error}"), true),
                }
            }
        }
        Outcome::CloseKeyboard
    }

    /// Typed text for the text box: `None` is Backspace.
    pub fn type_text(&mut self, typed: Option<&str>) {
        let Some(Popup::Text { text, .. }) = self.popup.as_mut() else { return };
        match typed {
            None => {
                text.pop();
            }
            Some(typed) if text.chars().count() + typed.chars().count() <= MAX_TEXT => text.push_str(typed),
            Some(_) => {}
        }
    }

    pub fn clear_text(&mut self) {
        if let Some(Popup::Text { text, .. }) = self.popup.as_mut() {
            text.clear();
        }
    }
}

/// The next or previous of `count` choices, going round.
/// The next filter: A and a fresh press go round, a held one stops at the
/// end (`input::cycle`).
pub(super) fn step(at: usize, count: usize, nav: Nav, held: bool) -> usize {
    crate::input::cycle(at, count, nav != Nav::Left, held && nav != Nav::Select)
}

/// Whether a press that moved nothing hit an end: up and down in the lists
/// of a tab, and left on the list of tabs, where nothing is.
fn bumped(nav: Nav, in_tab: bool, _tab: Tab) -> bool {
    match nav {
        Nav::Up | Nav::Down => in_tab,
        Nav::Left => !in_tab,
        _ => false,
    }
}
